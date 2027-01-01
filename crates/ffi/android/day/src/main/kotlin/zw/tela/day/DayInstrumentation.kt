package zw.tela.day

import android.app.Activity
import android.app.Instrumentation
import android.os.Bundle
import android.util.Base64
import android.util.Log
import java.math.BigDecimal
import java.net.Socket
import zw.tela.NewDevice
import zw.tela.NewReceipt
import zw.tela.NewReceipt.Line
import zw.tela.NewReceipt.Payment
import zw.tela.Receipt
import zw.tela.Status
import zw.tela.Tela
import zw.tela.TelaException

private const val DEVICE = 321
private const val SALE = "sale-1"
private const val OFFLINE_SALE = "sale-2"
private const val REFUND = "refund-1"

/**
 * A fiscal day with the stand-in for ZIMRA that `test.sh` starts. It has three parts, each in
 * a process of its own, so that the script can cut the connection and stop the app between
 * them. A fourth runs [TestDay], on the next fiscal day. All data is made up.
 */
class DayInstrumentation : Instrumentation() {
    private lateinit var arguments: Bundle

    override fun onCreate(arguments: Bundle) {
        super.onCreate(arguments)
        this.arguments = arguments
        start()
    }

    override fun onStart() {
        val report = try {
            when (val part = arguments.getString("part")) {
                "morning" -> morning()
                "offline" -> offline()
                "evening" -> evening()
                "test-day" -> testDay()
                "outage-start" -> outage { startOutage() }
                "outage-end" -> outage { endOutage() }
                else -> error("no part named $part")
            }
            "PASSED"
        } catch (error: Throwable) {
            "FAILED\n${Log.getStackTraceString(error)}"
        }
        finish(Activity.RESULT_OK, Bundle().apply { putString("report", report) })
    }

    private fun open(): Tela {
        val root = String(Base64.decode(arguments.getString("root"), Base64.DEFAULT))
        return Tela.openStandIn(targetContext, checkNotNull(arguments.getString("address")), root)
    }

    /** Registers, opens the day and makes a sale, which gets to FDMS. */
    private fun morning() = open().use { tela ->
        expect(refusal { open() }.code == "open_failed") { "opened twice" }
        var frozen: Throwable? = null
        runOnMainSync { frozen = runCatching { tela.status(DEVICE) }.exceptionOrNull() }
        expect(frozen is IllegalStateException) { "called on the main thread: $frozen" }

        val device = NewDevice(DEVICE, "SN-1", "Server", "v1", activationKey = "12AXC178")
        val unconfirmed = refusal { tela.register(device) }
        expect(unconfirmed.code == "taxpayer_not_confirmed") { "$unconfirmed" }
        val status = tela.register(device, unconfirmed.taxpayer?.tin)
        expect(status.day == null && status.waiting == 0) { "$status" }
        expect(tela.config(DEVICE).taxes.any { it.taxPercent == BigDecimal("15.50") }) { "no VAT" }

        expect(refusal { tela.submit(DEVICE, SALE, sale("INV-1")) }.code == "no_open_day") {
            "sold without a day"
        }
        expect(tela.openDay(DEVICE).fiscalDayNo == 1) { "not day 1" }
        expect(refusal { tela.renewCertificate(DEVICE) }.code == "day_already_open") {
            "renewed with a day open"
        }
        val sold = tela.submit(DEVICE, SALE, sale("INV-1"))
        expect(sold.total.compareTo(BigDecimal("11.55")) == 0) { "$sold" }
        expect(sold.taxes.single().taxAmount == BigDecimal("1.55")) { "$sold" }
        expect(accepted(tela, 1).qrUrl == sold.qrUrl) { "another receipt" }

        val refused = refusal { tela.submit(DEVICE, "sale-x", sale("INV-X", total = "11.555")) }
        expect(refused.code in listOf("invalid_value", "invalid_json")) { "$refused" }
        val wrong = refusal { tela.submit(DEVICE, "sale-x", sale("INV-X", paid = "11.54")) }
        expect(wrong.code == "receipt_refused" && wrong.problems.isNotEmpty()) { "$wrong" }
    }

    /** Sells and refunds without a connection. The script then stops the app. */
    private fun offline() {
        // Not closed: a phone that runs out of battery doesn't close it either.
        val tela = open()
        val sold = tela.submit(DEVICE, OFFLINE_SALE, sale("INV-2"))
        val refunded = tela.submit(DEVICE, REFUND, refund())
        expect(sold.receiptGlobalNo == 2 && refunded.receiptGlobalNo == 3) { "$sold $refunded" }
        expect(refunded.total.compareTo(BigDecimal("-1.55")) == 0) { "$refunded" }
        val status = wait("no failure") { tela.status(DEVICE).takeIf { it.sendingProblem != null } }
        expect(status.waiting == 2 && status.sendingProblem?.code == "fdms_no_answer") { "$status" }
        // Trying to close the day without a connection doesn't stop the shop from selling.
        expect(refusal { tela.closeDay(DEVICE) }.code == "fdms_no_answer") { "closed offline" }
        expect(tela.status(DEVICE).day?.state == Status.Day.State.OPENED) { "not open any more" }
        // For the evening, which has to find the same receipts.
        targetContext.getSharedPreferences("day", 0).edit()
            .putString(OFFLINE_SALE, sold.qrUrl)
            .putString(REFUND, refunded.qrUrl)
            .commit()
    }

    /** The connection is back. Everything gets sent, and the day closes. */
    private fun evening() {
        val printed = targetContext.getSharedPreferences("day", 0)
        // Without waiting: it has to stop the sending that starts when it opens.
        open().close()
        open().use { tela ->
            // As after a crash, when the app doesn't know whether the sale went through.
            val again = tela.submit(DEVICE, OFFLINE_SALE, sale("INV-2"))
            expect(again.qrUrl == printed.getString(OFFLINE_SALE, null)) { "$again" }
            expect(accepted(tela, 2).qrUrl == again.qrUrl) { "another sale" }
            expect(accepted(tela, 3).qrUrl == printed.getString(REFUND, null)) { "another refund" }
            wait("still sending") { tela.status(DEVICE).takeIf { it.waiting == 0 } }

            expect(wait("not closed") { tela.closeDay(DEVICE) } == 1) { "another day" }
            val status = tela.status(DEVICE)
            expect(status.day?.state == Status.Day.State.CLOSED) { "$status" }
            expect(status.lastReceiptGlobalNo == 3) { "$status" }
        }
    }

    /** The day that a person runs from the screen. `test.sh` stands in for them. */
    private fun testDay() = open().use { tela ->
        val lines = mutableListOf<String>()
        // The key in the phone signs the request. The day needs the new certificate, because
        // the stand-in refuses the old one from here on.
        renew(tela, DEVICE, lines::add)
        expect(tela.status(DEVICE).lastReceiptGlobalNo == 3) { "$lines" }
        val issued = targetContext.getSharedPreferences("issued-stand-in", 0)
        TestDay(tela, DEVICE, issued, Script(), lines::add).run()
        expect("the receipt waits on the phone" in lines.joinToString()) { "$lines" }
        expect(tela.receipt(DEVICE, 5).state == Receipt.State.ACCEPTED) { "$lines" }
        expect(lines.last() == "ZIMRA closed day 2. The last receipt is 7.") { "$lines" }
    }

    /** Either half of the long outage. In between, `test.sh` stops the app. */
    private fun outage(half: TestDay.() -> Unit) = open().use { tela ->
        val lines = mutableListOf<String>()
        val issued = targetContext.getSharedPreferences("issued-stand-in", 0)
        val before = tela.status(DEVICE).day?.state
        TestDay(tela, DEVICE, issued, Script(), lines::add).half()
        if (before == Status.Day.State.CLOSED) {
            expect(tela.status(DEVICE).waiting == 10) { "$lines" }
        } else {
            expect(lines.last() == "ZIMRA closed day 3. The last receipt is 19.") { "$lines" }
        }
    }

    private inner class Script : Connection {
        override fun ask(on: Boolean) {
            sendStatus(0, Bundle().apply { putString("connection", if (on) "on" else "off") })
            // `adb` only stops new connections. Tela keeps its last one open, which a phone in
            // airplane mode wouldn't, until `fake-fdms` ends it after 20 seconds.
            if (!on) Thread.sleep(25_000)
        }

        override fun isOn(): Boolean {
            val port = checkNotNull(arguments.getString("address")).substringAfterLast(':').toInt()
            // Refused right away when `adb` doesn't pass it on.
            return runCatching { Socket("127.0.0.1", port).close() }.isSuccess
        }
    }

    private fun accepted(tela: Tela, no: Int): Receipt = wait("receipt $no isn't accepted") {
        tela.receipt(DEVICE, no).takeIf { it.state == Receipt.State.ACCEPTED }
    }

    // The name needs four bytes in UTF-8 for one character, which Java and Rust pass on
    // differently.
    private fun sale(no: String, total: String = "11.5500", paid: String = "11.55") = NewReceipt(
        NewReceipt.Type.FISCAL_INVOICE,
        invoiceNo = no,
        currency = "USD",
        taxInclusive = true,
        lines = listOf(
            Line("Bread 🍞", BigDecimal("1E+1"), 3, BigDecimal("1.155"), BigDecimal(total), "19053100"),
        ),
        payments = listOf(Payment(Payment.Type.CASH, BigDecimal(paid))),
        buyer = NewReceipt.Buyer("Rudo Made Up", "2000000001"),
    )

    private fun refund() = NewReceipt(
        NewReceipt.Type.CREDIT_NOTE,
        invoiceNo = "CN-1",
        currency = "USD",
        taxInclusive = true,
        lines = listOf(
            Line("Bread", BigDecimal.ONE, 3, total = BigDecimal("-1.55"), hsCode = "19053100"),
        ),
        payments = listOf(Payment(Payment.Type.CASH, BigDecimal("-1.55"))),
        originalReceiptGlobalNo = 1,
        reason = "Returned",
    )

    private fun expect(right: Boolean, wrong: () -> String) = check(right, wrong)

    private fun refusal(act: () -> Any?): TelaException {
        try {
            act()
        } catch (refused: TelaException) {
            return refused
        }
        error("not refused")
    }

    private fun <T : Any> wait(wrong: String, get: () -> T?): T {
        repeat(300) {
            get()?.let { return it }
            Thread.sleep(200)
        }
        error(wrong)
    }
}
