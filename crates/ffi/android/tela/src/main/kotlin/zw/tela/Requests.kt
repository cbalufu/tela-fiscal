package zw.tela

import java.math.BigDecimal
import org.json.JSONArray
import org.json.JSONObject

// What an app gives Tela. These aren't data classes, so that printing one never puts an
// activation key or a buyer in a log.

/** A device to register with ZIMRA. */
public class NewDevice(
    /** The number ZIMRA gave the device. */
    public val deviceId: Int,
    /** The fiscal serial number that ZIMRA has for the device. */
    public val serialNo: String,
    /** As registered with ZIMRA. */
    public val modelName: String,
    public val modelVersion: String,
    /** The one-time key from ZIMRA. Tela doesn't store it. */
    public val activationKey: String,
    /**
     * Only if other software used the device before: the last global number it issued. FDMS
     * can report too low a number, and Tela would then use numbers twice.
     */
    public val lastReceiptGlobalNo: Int? = null,
)

/**
 * A receipt to issue. Tela works out the date, tax, total and numbers. Amounts are negative
 * on a credit note.
 */
public class NewReceipt(
    public val type: Type,
    /** From the app. It must never repeat for the taxpayer. */
    public val invoiceNo: String,
    /** Such as `USD`. */
    public val currency: String,
    /** Whether the lines already include tax. */
    public val taxInclusive: Boolean,
    public val lines: List<Line>,
    public val payments: List<Payment>,
    public val buyer: Buyer? = null,
    /** Notes only, and required there: the invoice being changed, from the same device. */
    public val originalReceiptGlobalNo: Int? = null,
    /** Notes only, and required there: why it is changed. */
    public val reason: String? = null,
) {
    public enum class Type(internal val text: String) {
        FISCAL_INVOICE("FiscalInvoice"),
        CREDIT_NOTE("CreditNote"),
        DEBIT_NOTE("DebitNote"),
    }

    public class Line(
        public val name: String,
        /** Above zero, on a credit note too. At most 6 decimals. */
        public val quantity: BigDecimal,
        /** One of [Config.taxes]. The rate comes from there too. */
        public val taxId: Int,
        /** The price of one, with at most 6 decimals. Leave it out if several have one price. */
        public val price: BigDecimal? = null,
        /** Can be left out if there is a price: Tela then rounds price times quantity. */
        public val total: BigDecimal? = null,
        /** Required if the taxpayer is registered for VAT. */
        public val hsCode: String? = null,
        /** Give one on every line or on none. */
        public val taxCode: String? = null,
        public val type: Type = Type.SALE,
    ) {
        /** A discount has the opposite sign to a sale. */
        public enum class Type(internal val text: String) {
            SALE("Sale"),
            DISCOUNT("Discount"),
        }
    }

    public class Payment(public val type: Type, public val amount: BigDecimal) {
        public enum class Type(internal val text: String) {
            CASH("Cash"),
            CARD("Card"),
            MOBILE_WALLET("MobileWallet"),
            COUPON("Coupon"),
            CREDIT("Credit"),
            BANK_TRANSFER("BankTransfer"),
            OTHER("Other"),
        }
    }

    public class Buyer(public val name: String, public val tin: String)
}

internal fun NewDevice.json(taxpayerTin: String?): JSONObject = JSONObject()
    .put("deviceId", deviceId)
    .put("serialNo", serialNo)
    .put("modelName", modelName)
    .put("modelVersion", modelVersion)
    .put("activationKey", activationKey)
    .putOpt("lastReceiptGlobalNo", lastReceiptGlobalNo)
    .putOpt("taxpayerTin", taxpayerTin)

internal fun NewReceipt.json(): JSONObject = JSONObject()
    .put("type", type.text)
    .put("invoiceNo", invoiceNo)
    .put("currency", currency)
    .put("taxInclusive", taxInclusive)
    .put("lines", JSONArray(lines.map { it.json() }))
    .put("payments", JSONArray(payments.map { it.json() }))
    .putOpt("buyer", buyer?.run { JSONObject().put("name", name).put("tin", tin) })
    .putOpt("originalReceiptGlobalNo", originalReceiptGlobalNo)
    .putOpt("reason", reason)

private fun NewReceipt.Line.json() = JSONObject()
    .put("type", type.text)
    .put("name", name)
    .put("quantity", quantity.text())
    .put("taxId", taxId)
    .putOpt("price", price?.text())
    .putOpt("total", total?.text())
    .putOpt("hsCode", hsCode)
    .putOpt("taxCode", taxCode)

private fun NewReceipt.Payment.json() =
    JSONObject().put("type", type.text).put("amount", amount.text())

/**
 * The same number without extra zeros: 11.5500 is 11.55, but 11.555 stays, for Tela to
 * refuse. Never like `1E+2`.
 */
private fun BigDecimal.text() = stripTrailingZeros().toPlainString()
