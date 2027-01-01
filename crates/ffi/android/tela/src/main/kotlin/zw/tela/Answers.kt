package zw.tela

import java.math.BigDecimal
import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject

// What Tela answers with. `openapi.json` says more about each field. Dates and times are
// text such as `2026-12-30T08:00:00`, in Zimbabwean time and without a time zone, as FDMS
// has them.

/** Who a device belongs to, as ZIMRA has it. */
public data class Taxpayer(val name: String, val tin: String, val branch: String)

/** Where a device stands, from Tela's own records. */
public data class Status(
    val deviceId: Int,
    /** The latest fiscal day, or null if Tela has never opened one. */
    val day: Day?,
    /** The last receipt issued. */
    val lastReceiptGlobalNo: Int?,
    /** Why nothing can be signed, or null if nothing is wrong. */
    val signingBlocked: String?,
    /** How many messages FDMS doesn't have yet. */
    val waiting: Int,
    /** The receipt that FDMS refused. Nothing after it is sent until it is sorted out. */
    val refusedReceiptGlobalNo: Int?,
    /** Why the last attempt to send failed. */
    val sendingProblem: TelaException?,
    /** The time on the phone, in Zimbabwe. */
    val now: String,
    /**
     * How many seconds the phone's clock was behind FDMS's at the last answer, or negative if
     * it is ahead. Warn if it is more than about 30 either way.
     */
    val secondsBehindFdms: Long?,
    val certificate: Certificate,
    /** Whether the key is in the phone's secure hardware. */
    val keyInHardware: Boolean,
) {
    public data class Day(
        val fiscalDayNo: Int,
        val state: State,
        val openedAt: String,
        /** The most hours it may stay open. After that it takes no receipts. */
        val maxHours: Int,
        /** How long until then. Means nothing once the day is closed. */
        val secondsLeft: Long,
        /** Whether to tell the user now to close the day, which ZIMRA requires. */
        val closeSoon: Boolean,
        /**
         * Receipts that FDMS marked red or grey. If there are any, someone has to close the
         * day in ZIMRA's portal. Show this to a person.
         */
        val faultyReceiptGlobalNos: List<Int>,
    ) {
        /** It takes receipts when [OPENED] or [CLOSE_FAILED]. */
        public enum class State { OPENED, CLOSE_INITIATED, CLOSE_FAILED, CLOSED }
    }

    public data class Certificate(
        val validTill: String,
        val renewFrom: String,
        /** Whether it is time for [Tela.renewCertificate], with no day open. */
        val renewNow: Boolean,
    )
}

/** What ZIMRA has on record for the seller, to print on receipts and to pick taxes from. */
public data class Config(
    val deviceId: Int,
    val deviceSerialNo: String?,
    /** The unclosed day this holds for. After it, rates and details can change. */
    val fiscalDayNo: Int?,
    val seller: Seller,
    /** Every tax ZIMRA lists, also those that aren't valid yet or any more. */
    val taxes: List<Tax>,
    /** Where a buyer can check a receipt by hand. Print it beside the verification code. */
    val verificationUrl: String,
) {
    public data class Seller(
        val tin: String,
        val name: String?,
        val vatNumber: String?,
        val branchName: String?,
        val address: Address,
        val phoneNo: String?,
        val email: String?,
    )

    public data class Address(
        val houseNo: String?,
        val street: String?,
        val city: String?,
        val district: String?,
        val province: String?,
    )

    public data class Tax(
        /** For [NewReceipt.Line.taxId]. It can be listed more than once, with other dates. */
        val taxId: Int,
        val name: String?,
        /** Null when exempt, which isn't the same as 0%. */
        val taxPercent: BigDecimal?,
        val validFrom: String,
        val validTill: String?,
    )
}

/** A day that was opened. */
public data class OpenedDay(val fiscalDayNo: Int, val openedAt: String)

/** A signed receipt. It can be printed in any [state]. */
public data class Receipt(
    val state: State,
    val fiscalDayNo: Int,
    /** Its place in the day. */
    val receiptCounter: Int,
    /** Its place in the life of the device. */
    val receiptGlobalNo: Int,
    /** The date it was signed with. Print this one. */
    val receiptDate: String,
    val currency: String,
    /** Negative on a credit note. */
    val total: BigDecimal,
    val taxes: List<Tax>,
    val receiptHash: String,
    /** The text for the QR code. */
    val qrUrl: String,
    /** Print this under the QR code. */
    val verificationCode: String,
    /** What FDMS said, or null until it has the receipt. */
    val fdms: Fdms?,
) {
    /** How far it has got with FDMS. */
    public enum class State { QUEUED, SENDING, ACCEPTED, ACCEPTED_WITH_ERRORS, NEEDS_ATTENTION }

    public data class Tax(
        val taxId: Int,
        val taxCode: String?,
        /** Null when exempt. */
        val taxPercent: BigDecimal?,
        val taxAmount: BigDecimal,
        /** Tax included. */
        val salesAmountWithTax: BigDecimal,
    )

    public data class Fdms(val receiptId: Long, val problems: List<Mark>)

    /** Something FDMS found wrong. [color] is `Red`, `Grey` or `Yellow`. */
    public data class Mark(val rule: String, val color: String)
}

internal fun status(json: JSONObject): Status {
    val queue = json.getJSONObject("queue")
    val clock = json.getJSONObject("clock")
    val certificate = json.getJSONObject("certificate")
    return Status(
        deviceId = json.getInt("deviceId"),
        day = json.optJSONObject("day")?.let {
            val faulty = it.getJSONArray("faultyReceiptGlobalNos")
            Status.Day(
                fiscalDayNo = it.getInt("fiscalDayNo"),
                state = Status.Day.State.valueOf(it.constant("state")),
                openedAt = it.getString("openedAt"),
                maxHours = it.getInt("maxHours"),
                secondsLeft = it.getLong("secondsLeft"),
                closeSoon = it.getBoolean("closeSoon"),
                faultyReceiptGlobalNos = List(faulty.length(), faulty::getInt),
            )
        },
        lastReceiptGlobalNo = json.int("lastReceiptGlobalNo"),
        signingBlocked = json.text("signingBlocked"),
        waiting = queue.getInt("waiting"),
        refusedReceiptGlobalNo = queue.int("refusedReceiptGlobalNo"),
        sendingProblem = queue.optJSONObject("problem")?.let(::refusal),
        now = clock.getString("now"),
        secondsBehindFdms =
            if (clock.has("secondsBehindFdms")) clock.getLong("secondsBehindFdms") else null,
        certificate = Status.Certificate(
            validTill = certificate.getString("validTill"),
            renewFrom = certificate.getString("renewFrom"),
            renewNow = certificate.getBoolean("renewNow"),
        ),
        keyInHardware = json.getJSONObject("key").getString("protection") == "hardware",
    )
}

internal fun config(json: JSONObject): Config {
    val seller = json.getJSONObject("seller")
    val address = seller.getJSONObject("address")
    return Config(
        deviceId = json.getInt("deviceId"),
        deviceSerialNo = json.text("deviceSerialNo"),
        fiscalDayNo = json.int("fiscalDayNo"),
        seller = Config.Seller(
            tin = seller.getString("tin"),
            name = seller.text("name"),
            vatNumber = seller.text("vatNumber"),
            branchName = seller.text("branchName"),
            address = Config.Address(
                houseNo = address.text("houseNo"),
                street = address.text("street"),
                city = address.text("city"),
                district = address.text("district"),
                province = address.text("province"),
            ),
            phoneNo = seller.text("phoneNo"),
            email = seller.text("email"),
        ),
        taxes = json.getJSONArray("taxes").objects {
            Config.Tax(
                taxId = it.getInt("taxId"),
                name = it.text("name"),
                taxPercent = it.text("taxPercent")?.toBigDecimal(),
                validFrom = it.getString("validFrom"),
                validTill = it.text("validTill"),
            )
        },
        verificationUrl = json.getString("verificationUrl"),
    )
}

internal fun receipt(json: JSONObject): Receipt = Receipt(
    state = Receipt.State.valueOf(json.constant("state")),
    fiscalDayNo = json.getInt("fiscalDayNo"),
    receiptCounter = json.getInt("receiptCounter"),
    receiptGlobalNo = json.getInt("receiptGlobalNo"),
    receiptDate = json.getString("receiptDate"),
    currency = json.getString("currency"),
    total = json.getString("total").toBigDecimal(),
    taxes = json.getJSONArray("taxes").objects {
        Receipt.Tax(
            taxId = it.getInt("taxId"),
            taxCode = it.text("taxCode"),
            taxPercent = it.text("taxPercent")?.toBigDecimal(),
            taxAmount = it.getString("taxAmount").toBigDecimal(),
            salesAmountWithTax = it.getString("salesAmountWithTax").toBigDecimal(),
        )
    },
    receiptHash = json.getString("receiptHash"),
    qrUrl = json.getString("qrUrl"),
    verificationCode = json.getString("verificationCode"),
    fdms = json.optJSONObject("fdms")?.let { fdms ->
        Receipt.Fdms(
            receiptId = fdms.getLong("receiptId"),
            problems = fdms.getJSONArray("problems")
                .objects { Receipt.Mark(it.getString("rule"), it.getString("color")) },
        )
    },
)

internal fun refusal(json: JSONObject): TelaException =
    TelaException(json.getString("code"), json.getString("message"), json)

internal fun <T> JSONArray.objects(read: (JSONObject) -> T): List<T> =
    List(length()) { read(getJSONObject(it)) }

/** Null if it is left out. `optString` would give an empty text. */
internal fun JSONObject.text(name: String): String? = if (has(name)) getString(name) else null

internal fun JSONObject.int(name: String): Int? = if (has(name)) getInt(name) else null

private fun JSONObject.constant(name: String) = getString(name).uppercase(Locale.ROOT)
