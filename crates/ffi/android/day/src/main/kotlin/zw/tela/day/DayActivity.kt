package zw.tela.day

import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.net.ConnectivityManager
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.util.Base64
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.concurrent.thread
import zw.tela.NewDevice
import zw.tela.Taxpayer
import zw.tela.Tela
import zw.tela.TelaException

/** One for the process, because only one can use the records at a time. */
private object App {
    private var tela: Tela? = null

    @Synchronized
    fun tela(context: Context, address: String?, root: String?): Tela =
        tela ?: context.applicationContext.let {
            if (address == null || root == null) Tela.open(it) else Tela.openStandIn(it, address, root)
        }.also { tela = it }
}

/**
 * Registers a device on ZIMRA's TEST system, and runs [TestDay] with it. To try the screen
 * itself without ZIMRA, start it with the `address` and `root` of a stand-in.
 */
class DayActivity : Activity() {
    private val address by lazy { intent.getStringExtra("address") }
    private val settings by lazy { records("app") }
    private lateinit var form: LinearLayout
    private lateinit var device: EditText
    private lateinit var serial: EditText
    private lateinit var model: EditText
    private lateinit var version: EditText
    private lateinit var last: EditText
    private lateinit var activation: EditText
    private lateinit var start: Button
    private lateinit var renew: Button
    private lateinit var report: TextView
    private lateinit var copy: Button
    private lateinit var scroll: ScrollView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val padding = (24 * resources.displayMetrics.density).toInt()
        form = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val plain = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        device = field("Device number", InputType.TYPE_CLASS_NUMBER)
        serial = field("Serial number", plain)
        model = field("Model name, as registered with ZIMRA", plain)
        version = field("Model version", plain)
        last = field("Last receipt number used, if any", InputType.TYPE_CLASS_NUMBER)
        activation = field(
            "Activation key",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD,
        ).apply {
            // Android must not keep it anywhere.
            isSaveEnabled = false
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
            }
        }
        start = Button(this).apply { setOnClickListener { begin() } }
        renew = Button(this).apply {
            text = "Renew the certificate, then run a day"
            setOnClickListener { confirmRenewing() }
        }
        report = TextView(this).apply {
            textSize = 16f
            setPadding(0, padding, 0, padding)
            setTextIsSelectable(true)
        }
        copy = Button(this).apply {
            text = "Copy result"
            visibility = View.GONE
            setOnClickListener {
                getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("Tela test day", report.text))
            }
        }
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padding, padding, padding, padding)
            listOf(form, start, renew, report, copy).forEach(::addView)
        }
        scroll = ScrollView(this).apply {
            // Keeps clear of the status bar and the title.
            fitsSystemWindows = true
            addView(column)
        }
        setContentView(scroll)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        show(getString(R.string.intro))
    }

    private fun field(label: String, type: Int) = EditText(this).apply {
        hint = label
        inputType = type
        form.addView(this)
    }

    private fun registered(): Int = settings.getInt("device", 0)

    /** Whether ZIMRA no longer takes the certificate that is here. */
    private fun refused(): Boolean = settings.getBoolean("refused", false)

    private fun registering() = registered() == 0 || refused()

    private fun show(first: String) {
        report.text = first
        buttons()
    }

    private fun buttons() {
        form.visibility = if (registering()) View.VISIBLE else View.GONE
        renew.visibility = if (registering()) View.GONE else View.VISIBLE
        start.text = when {
            refused() -> "Register this phone again"
            registering() -> "Register this phone"
            else -> "Run the test day"
        }
        if (refused()) {
            device.setText(registered().toString())
            // Tela knows it, from its own receipts.
            last.visibility = View.GONE
        }
    }

    private fun say(line: String) = runOnUiThread {
        report.append("\n\n$line")
        // The newest line can be a request to the person.
        scroll.post { scroll.scrollTo(0, scroll.getChildAt(0).height) }
    }

    private fun records(name: String) =
        getSharedPreferences(if (address == null) name else "$name-stand-in", MODE_PRIVATE)

    private fun tela(): Tela {
        val root = intent.getStringExtra("root")?.let { String(Base64.decode(it, Base64.DEFAULT)) }
        return App.tela(this, address, root)
    }

    /** Does slow work away from the screen, and says how it went. */
    private fun work(act: () -> Unit) {
        start.isEnabled = false
        renew.isEnabled = false
        copy.visibility = View.GONE
        thread {
            try {
                act()
            } catch (stopped: Stopped) {
                say("${stopped.message}")
            } catch (refused: TelaException) {
                say("Tela refused: ${refused.code}: ${refused.message}")
                if (refused.fdmsStatus == 401) {
                    settings.edit().putBoolean("refused", true).commit()
                    say(
                        "ZIMRA no longer takes this phone's certificate. Choose Reset Device " +
                            "Activation for the device in ZIMRA's portal. Then fill in the form " +
                            "above, and register this phone again. Don't uninstall the app.",
                    )
                }
            } catch (error: Exception) {
                say("FAILED: $error")
            }
            runOnUiThread {
                buttons()
                start.isEnabled = true
                renew.isEnabled = true
                copy.visibility = View.VISIBLE
            }
        }
    }

    private fun begin() {
        if (registering()) return register(null)
        show("Tela test day, on ZIMRA's TEST system. Android ${Build.VERSION.RELEASE}, ${Build.MODEL}.")
        work {
            TestDay(tela(), registered(), records("issued"), Phone(), ::say).run()
            say("PASSED. The whole day worked from this phone.")
        }
    }

    private fun confirmRenewing() {
        AlertDialog.Builder(this)
            .setTitle("Replace the certificate?")
            .setMessage(
                "ZIMRA gives this phone a new certificate, and may stop taking the old one at " +
                    "once. The key stays the same.\n\n" +
                    "If ZIMRA's answer gets lost, the device may have to be reset in its portal.",
            )
            .setPositiveButton("Renew") { _, _ -> renewAndRun() }
            .setNegativeButton("Cancel") { _, _ -> show("Not renewed. Nothing has changed.") }
            .show()
    }

    private fun renewAndRun() {
        show("Renewing on ZIMRA's TEST system. Android ${Build.VERSION.RELEASE}, ${Build.MODEL}.")
        work {
            renew(tela(), registered(), ::say)
            TestDay(tela(), registered(), records("issued"), Phone(), ::say, cutting = false).run()
            say("PASSED. The certificate was renewed, and a whole day worked with the new one.")
        }
    }

    /** The first time without [confirmed], which only asks who the device belongs to. */
    private fun register(confirmed: Taxpayer?) {
        val number = device.text.toString().toIntOrNull()
        if (number == null || number == 0) return show("Fill in the device number.")
        val new = NewDevice(
            number,
            serial.text.toString().trim(),
            model.text.toString().trim(),
            version.text.toString().trim(),
            activation.text.toString().trim(),
            last.text.toString().toIntOrNull(),
        )
        show(if (confirmed == null) "Asking ZIMRA who the device belongs to." else "Registering.")
        work {
            try {
                tela().register(new, confirmed?.tin)
            } catch (refused: TelaException) {
                refused.taxpayer?.let { owner -> return@work runOnUiThread { confirm(owner) } }
                // The app was stopped right after registering.
                if (refused.code != "device_exists") throw refused
            }
            settings.edit().putInt("device", number).remove("refused").commit()
            runOnUiThread {
                activation.text.clear()
                show("This phone is registered. Its key can't leave it, so don't uninstall the app.")
            }
        }
    }

    private fun confirm(owner: Taxpayer) {
        AlertDialog.Builder(this)
            .setTitle("Register this phone?")
            .setMessage(
                "The device belongs to ${owner.name}, ${owner.branch}, TIN ${owner.tin}.\n\n" +
                    "This ends its registration on any other phone or computer.",
            )
            .setPositiveButton("Register") { _, _ -> register(owner) }
            .setNegativeButton("Cancel") { _, _ -> show("Not registered. Nothing has changed.") }
            .show()
    }

    /** The person switches the connection, because an app may not. */
    private inner class Phone : Connection {
        override fun ask(on: Boolean) = say(
            if (on) {
                "NOW TURN THE CONNECTION BACK ON."
            } else {
                "NOW TURN ON AIRPLANE MODE, and Wi-Fi off if it stays on. This waits for you."
            },
        )

        override fun isOn(): Boolean =
            getSystemService(ConnectivityManager::class.java).activeNetwork != null
    }
}
