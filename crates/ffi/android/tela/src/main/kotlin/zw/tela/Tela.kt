package zw.tela

import android.content.Context
import android.os.Looper
import android.util.Log
import java.io.Closeable
import java.io.File
import org.json.JSONObject

/**
 * Tela inside an app: it issues fiscal receipts, and sends them to ZIMRA in the background
 * for as long as it is open. So far only to ZIMRA's TEST system.
 *
 * Open it once and keep it for the whole process, because only one can use the records at a
 * time. Selling works without a connection. Android stops apps that aren't used, and
 * receipts then wait: open Tela again from a scheduled job, such as WorkManager, to send
 * them.
 *
 * Every call can be made from any thread but the main one, since they use the disk and some
 * wait for ZIMRA, for up to about a minute. A refusal is a [TelaException].
 *
 * After `restart_needed`, close this, open Tela again and repeat the call. A receipt needs
 * the same idempotency key again.
 */
public class Tela private constructor(private val tela: Long) : Closeable {
    @Volatile
    private var closed = false

    /**
     * Registers a device with ZIMRA, with a new key in the phone's own key store. It can be
     * repeated after any failure, and carries on from where it got to.
     *
     * Leave [taxpayerTin] out the first time. The call is then refused with
     * `taxpayer_not_confirmed`, and [TelaException.taxpayer] says who the device belongs to,
     * without using up the activation key. Show that to a person, and give their TIN once
     * they agree.
     *
     * This ends any earlier registration of the device, on whatever machine it was.
     *
     * A device that is here already is refused with `device_exists`, unless ZIMRA no longer
     * takes its certificate. Then this registers it again, and its records stay.
     */
    public fun register(device: NewDevice, taxpayerTin: String? = null): Status =
        status(call("POST", "/v1/devices", device.json(taxpayerTin)))

    /** Where the device stands. It works offline. */
    public fun status(deviceId: Int): Status = status(get(deviceId, "status"))

    /**
     * Gets a new certificate from ZIMRA, for the same key. Do it once
     * [Status.Certificate.renewNow] is true, when no day is open: without a valid
     * certificate, no receipts can be issued.
     *
     * Repeat it after any failure. If it is then refused with `fdms_refused` and
     * [TelaException.fdmsStatus] is 401, ZIMRA doesn't take the certificate any more. The
     * device has to be reset in ZIMRA's portal, and then registered again with [register].
     */
    public fun renewCertificate(deviceId: Int): Status = status(post(deviceId, "certificate/renew"))

    /** The seller's details and taxes. It works offline. */
    public fun config(deviceId: Int): Config = config(get(deviceId, "config"))

    /** Opens a fiscal day. It works offline, with the last config that ZIMRA sent. */
    public fun openDay(deviceId: Int): OpenedDay = post(deviceId, "days").run {
        OpenedDay(getInt("fiscalDayNo"), getString("openedAt"))
    }

    /**
     * Closes the fiscal day, once every receipt was sent. Returns its number, or null if
     * ZIMRA is still working on it: then ask again a little later.
     */
    public fun closeDay(deviceId: Int): Int? = post(deviceId, "days/current/close").run {
        if (getString("state") == "closed") getInt("fiscalDayNo") else null
    }

    /**
     * Issues a receipt, and returns it ready to print. It is sent in the background.
     *
     * [idempotencyKey] is the app's own name for this sale. Save it before calling. After a
     * crash or an error, call again with the same one: Tela then returns the same receipt,
     * and never issues a second one.
     */
    public fun submit(deviceId: Int, idempotencyKey: String, receipt: NewReceipt): Receipt =
        receipt(post(deviceId, "receipts", receipt.json(), idempotencyKey))

    /** A receipt as it is now, for instance to see whether ZIMRA has it. It works offline. */
    public fun receipt(deviceId: Int, receiptGlobalNo: Int): Receipt =
        receipt(get(deviceId, "receipts/$receiptGlobalNo"))

    /** Sends a receipt again that ZIMRA refused, once the reason is gone. */
    public fun sendAgain(deviceId: Int, receiptGlobalNo: Int): Receipt =
        receipt(post(deviceId, "receipts/$receiptGlobalNo/send-again"))

    /**
     * Stops sending, and returns once Tela can be opened again. That can take about a minute
     * if it is talking to ZIMRA. Nothing is lost: what wasn't sent stays on the phone. Don't
     * call it from the `log` given to [open].
     */
    override fun close() {
        offTheMainThread()
        closed = true
        Native.close(tela)
    }

    private fun get(deviceId: Int, path: String) = call("GET", "/v1/devices/$deviceId/$path")

    private fun post(deviceId: Int, path: String, body: JSONObject? = null, key: String? = null) =
        call("POST", "/v1/devices/$deviceId/$path", body, key)

    private fun call(
        method: String,
        path: String,
        body: JSONObject? = null,
        key: String? = null,
    ): JSONObject {
        offTheMainThread()
        check(!closed) { "Tela is closed" }
        val answer = JSONObject(Native.call(tela, method, path, key, body?.toString()))
        val json = answer.getJSONObject("body")
        if (answer.getInt("status") >= 400) throw refusal(json)
        return json
    }

    public companion object {
        /**
         * Opens Tela's records, or makes them the first time. They are in a folder that
         * Android leaves out of backups, because an old copy would repeat receipt numbers.
         *
         * [log] gets messages for whoever looks after the app, on any thread. They never
         * hold keys or buyers. By default they go to Android's log.
         *
         * Fails with `open_failed` if the records can't be used, or are in use already.
         */
        @JvmStatic
        @JvmOverloads
        public fun open(context: Context, log: (String) -> Unit = ::toAndroid): Tela =
            open(context, null, null, log)

        /**
         * The same, but talks to a stand-in for ZIMRA, such as `fake-fdms`, to test an app
         * without ZIMRA. [address] has to be `https://localhost` with a port, and [root] is
         * the PEM certificate that vouches for it. Its records are kept apart.
         */
        @JvmStatic
        public fun openStandIn(context: Context, address: String, root: String): Tela =
            open(context, address, root, ::toAndroid)

        private fun open(
            context: Context,
            address: String?,
            root: String?,
            log: (String) -> Unit,
        ): Tela {
            offTheMainThread()
            val name = if (address == null) "tela" else "tela-stand-in"
            val folder = File(context.noBackupFilesDir, name)
            try {
                folder.mkdirs()
                val keys = if (address == null) "tela-device" else "tela-stand-in-device"
                return Tela(Native.open(Host(keys, log), folder.path, address, root))
            } catch (error: RuntimeException) {
                throw TelaException("open_failed", error.message?.removePrefix("Rust error: ") ?: "$error")
            }
        }

        private fun toAndroid(text: String) {
            Log.w("Tela", text)
        }

        private fun offTheMainThread() {
            check(Looper.myLooper() != Looper.getMainLooper()) {
                "Tela can't be called on the main thread, because it would freeze the app"
            }
        }
    }
}
