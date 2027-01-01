package zw.tela.day

import android.content.SharedPreferences
import java.math.BigDecimal
import zw.tela.Config
import zw.tela.NewReceipt
import zw.tela.NewReceipt.Line
import zw.tela.NewReceipt.Payment
import zw.tela.Receipt
import zw.tela.Status.Day.State
import zw.tela.Tela
import zw.tela.TelaException

/** How long ZIMRA gets to answer about one receipt, or to close the day. */
private const val PATIENCE = 180_000L

/** How long the person gets to switch the connection off or on. */
private const val PERSON = 600_000L

private const val NOTHING_WAITS = "Nothing waits, so the connection wasn't really off, or came back. " +
    "Use Run the test day to finish this day, then start again."

/** How many receipts wait in [TestDay.startOutage]. The last one is a return. */
private const val WAITING = 10

/** Why the day stopped, for a person to read. */
class Stopped(message: String) : Exception(message)

/** Lets the day cut the phone's connection, or ask for it. */
interface Connection {
    /** Asks for it to be on or off. Doesn't wait. */
    fun ask(on: Boolean)

    fun isOn(): Boolean
}

/**
 * Replaces the device's certificate. ZIMRA takes only the latest one, so a [TestDay]
 * afterwards shows whether the new one works.
 */
fun renew(tela: Tela, device: Int, say: (String) -> Unit) {
    say("The certificate now is valid until ${tela.status(device).certificate.validTill}.")
    say("Asking ZIMRA for a new certificate.")
    val renewed = try {
        tela.renewCertificate(device)
    } catch (refused: TelaException) {
        if (refused.code != "fdms_no_answer") throw refused
        throw Stopped(
            "ZIMRA didn't answer: ${refused.message}\n" +
                "It may have made a new certificate that never got here. Copy this result, then " +
                "tap the same button again. That shows whether ZIMRA still takes the old one.",
        )
    }
    say("RENEWED. The new certificate is valid until ${renewed.certificate.validTill}.")
}

/**
 * A whole fiscal day on ZIMRA's test system, for a registered device. It issues the same
 * receipts as `packaging/api_test_day.py`, one of them without a connection if [cutting].
 *
 * It stops at the first receipt that ZIMRA finds fault with. If something else stops it, run
 * it again: it carries on with the same day, and no receipt is issued twice.
 */
class TestDay(
    private val tela: Tela,
    private val device: Int,
    /** Remembers which receipts were issued, so that the connection is cut only once. */
    private val issued: SharedPreferences,
    private val connection: Connection,
    private val say: (String) -> Unit,
    private val cutting: Boolean = true,
) {
    fun run() {
        if (tela.status(device).day?.state != State.CLOSE_INITIATED) {
            val no = open()
            val tax = tax()
            // First what ZIMRA has accepted before, so that a fault further down has one
            // possible cause. None of these is exactly half a cent.
            issue(no, "PLAIN", receipt("Tomatoes, packet", tax, "1.10", "2", "2.20"))
            // 0.66267 goes down, and 4.44975 goes up.
            val down = receipt("Tomatoes, per kg", tax, "1.99", "0.333", "0.66")
            val sold = issue(no, "OFFLINE", down, offline = cutting)
            issue(no, "UP", receipt("Tomatoes, per kg", tax, "3.49", "1.275", "4.45"))
            issue(no, "RETURN", receipt("Tomatoes, per kg", tax, "-1.99", "0.333", "-0.66", sold))
        }
        finish()
    }

    /**
     * The first half of a long outage. It sells once with a connection, and then leaves
     * [WAITING] receipts signed without one. Close [tela] before the connection is back, and
     * they stay on the phone until [endOutage], however long that is.
     */
    fun startOutage() {
        if (tela.status(device).day?.state == State.CLOSE_INITIATED) finish()
        val no = open()
        val tax = tax()
        issue(no, "BEFORE", receipt("Tomatoes, packet", tax, "1.10", "2", "2.20"))
        switch(on = false)
        // Only what ZIMRA has accepted before, so that being late is the one new thing.
        val sale = receipt("Tomatoes, per kg", tax, "1.99", "0.333", "0.66")
        val first = sign(no, "LATE-1", sale)
        for (n in 2 until WAITING) sign(no, "LATE-$n", sale)
        val back = receipt("Tomatoes, per kg", tax, "-1.99", "0.333", "-0.66", first)
        val last = sign(no, "LATE-$WAITING", back)
        val status = until(PATIENCE, NOTHING_WAITS) {
            tela.status(device).takeIf { it.waiting > 0 && it.sendingProblem != null }
        }
        // Fewer only if an earlier try stopped halfway and the connection came back.
        say("ZIMRA can't be reached, and ${status.waiting} receipts wait on the phone.")
        issued.edit().putInt("first late", first).putInt("last late", last).commit()
    }

    /** The second half. Everything that waits is sent, and ZIMRA has to accept it all. */
    fun endOutage() {
        val day = checkNotNull(tela.status(device).day)
        if (day.state == State.OPENED || day.state == State.CLOSE_FAILED) {
            say("${tela.status(device).waiting} messages still have to be sent.")
            for (no in issued.getInt("first late", 0)..issued.getInt("last late", 0)) accepted(no)
            // A sale after an outage has to work too. It can't if the day has become too long.
            if (tela.status(device).day!!.secondsLeft > 60) {
                issue(
                    day.fiscalDayNo,
                    "AFTER",
                    receipt("Tomatoes, packet", tax(), "1.10", "2", "2.20"),
                )
            } else {
                say("The day has reached ZIMRA's limit, so there is no sale after the outage.")
            }
        }
        if (day.state != State.CLOSED) finish()
    }

    /** Opens a day, or carries on with the one that is open. */
    private fun open(): Int {
        val status = tela.status(device)
        say("The key is in ${if (status.keyInHardware) "secure hardware" else "SOFTWARE only"}.")
        val day = status.day
        if (day?.state == State.OPENED || day?.state == State.CLOSE_FAILED) {
            say("Carrying on with day ${day.fiscalDayNo}.")
            return day.fiscalDayNo
        }
        return tela.openDay(device).fiscalDayNo.also { say("Opened day $it.") }
    }

    private fun tax(): Config.Tax {
        val tax = highestTax(tela.config(device), today = tela.status(device).now.take(10))
        say("Using tax ${tax.taxId} (${tax.taxPercent ?: "exempt"}%).")
        return tax
    }

    private fun finish() {
        val closed = close()
        say("ZIMRA closed day $closed. The last receipt is ${tela.status(device).lastReceiptGlobalNo}.")
    }

    /** Issues one receipt, and waits for what ZIMRA says about it. */
    private fun issue(
        day: Int,
        name: String,
        receipt: (String) -> NewReceipt,
        offline: Boolean = false,
    ): Int {
        val cut = offline && !issued.contains(invoiceNo(day, name))
        if (cut) switch(on = false)
        val no = sign(day, name, receipt)
        if (cut) {
            until(PATIENCE, "The receipt didn't wait, so the connection wasn't really off.") {
                tela.status(device).takeIf { it.waiting > 0 && it.sendingProblem != null }
            }
            say("ZIMRA can't be reached, and the receipt waits on the phone.")
            switch(on = true)
        }
        accepted(no)
        return no
    }

    private fun invoiceNo(day: Int, name: String) = "TELA-$device-$day-PHONE-$name"

    /** Issues one receipt, without waiting for ZIMRA. */
    private fun sign(day: Int, name: String, receipt: (String) -> NewReceipt): Int {
        val invoiceNo = invoiceNo(day, name)
        val body = receipt(invoiceNo)
        val saved = tela.submit(device, invoiceNo, body)
        issued.edit().putBoolean(invoiceNo, true).commit()
        // An app that lost the answer asks again. It must get the same receipt.
        val again = tela.submit(device, invoiceNo, body)
        if (again.receiptGlobalNo != saved.receiptGlobalNo || again.qrUrl != saved.qrUrl) {
            throw Stopped("STOP: asking again with the same key gave a different receipt.")
        }
        val no = saved.receiptGlobalNo
        val line = body.lines.single()
        say(
            "Signed receipt $no: ${line.quantity} x ${line.price} = ${saved.total}, with " +
                "${saved.taxes.single().taxAmount} tax.\n${saved.qrUrl}",
        )
        return no
    }

    /** Waits until ZIMRA has accepted a receipt. Stops if it finds fault with it. */
    private fun accepted(no: Int) {
        val late = "ZIMRA hasn't answered about receipt $no yet. It is saved. Run this again later."
        val answered = until(PATIENCE, late) {
            tela.receipt(device, no)
                .takeIf { it.state != Receipt.State.QUEUED && it.state != Receipt.State.SENDING }
        }
        if (answered.state != Receipt.State.ACCEPTED) {
            val marks = answered.fdms?.problems.orEmpty().joinToString { "${it.color} ${it.rule}" }
            throw Stopped(
                "STOP: receipt $no is ${answered.state} $marks\n" +
                    "Don't run this again yet, and don't uninstall the app. The day is still open.",
            )
        }
        say("ZIMRA accepted receipt $no.")
    }

    private fun switch(on: Boolean) {
        connection.ask(on)
        val wrong = "The connection is still ${if (on) "off" else "on"}. Run this again later."
        until(PERSON, wrong) { connection.isOn().takeIf { it == on } }
    }

    private fun close(): Int {
        say("Closing the day.")
        return until(PATIENCE, "ZIMRA is still closing the day. Run this again in a while.") {
            try {
                tela.closeDay(device)
            } catch (refused: TelaException) {
                if (refused.code !in listOf("not_all_sent", "fdms_no_answer")) throw refused
                null
            }
        }
    }

    /** The highest rate that this seller can charge today. */
    private fun highestTax(config: Config, today: String): Config.Tax {
        fun rate(tax: Config.Tax) = tax.taxPercent ?: BigDecimal.ZERO
        return config.taxes
            .filter { it.validFrom <= today && today <= (it.validTill ?: today) }
            .filter { config.seller.vatNumber != null || rate(it).signum() == 0 }
            .maxByOrNull(::rate)
            ?: throw Stopped("ZIMRA lists no tax rate that this taxpayer can use today.")
    }

    /**
     * Without the line's total, so that Tela works it out and rounds it. The payment has to
     * match, so a different rounding is refused.
     */
    private fun receipt(
        name: String,
        tax: Config.Tax,
        price: String,
        quantity: String,
        total: String,
        original: Int? = null,
    ): (String) -> NewReceipt = { invoiceNo ->
        NewReceipt(
            if (original == null) NewReceipt.Type.FISCAL_INVOICE else NewReceipt.Type.CREDIT_NOTE,
            invoiceNo,
            currency = "USD",
            taxInclusive = true,
            lines = listOf(
                Line(name, BigDecimal(quantity), tax.taxId, BigDecimal(price), hsCode = "07020000"),
            ),
            payments = listOf(Payment(Payment.Type.CASH, BigDecimal(total))),
            originalReceiptGlobalNo = original,
            reason = original?.let { "Test of a return" },
        )
    }

    private fun <T : Any> until(patience: Long, late: String, get: () -> T?): T {
        val end = System.nanoTime() + patience * 1_000_000
        while (true) {
            get()?.let { return it }
            if (System.nanoTime() > end) throw Stopped(late)
            Thread.sleep(500)
        }
    }
}
