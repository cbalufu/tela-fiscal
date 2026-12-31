package zw.tela

import org.json.JSONArray
import org.json.JSONObject

/** Why Tela refused, or couldn't do, what it was asked. */
public class TelaException internal constructor(
    /**
     * What to go by in code. It never changes for the same problem, but later versions can
     * add more. They are the ones in `openapi.json`, and `open_failed` from [Tela.open].
     */
    public val code: String,
    /** For people. It can change. */
    message: String,
    private val details: JSONObject = JSONObject(),
) : Exception(message) {
    /** With `taxpayer_not_confirmed`: who the device belongs to. */
    public val taxpayer: Taxpayer?
        get() = details.optJSONObject("taxpayer")?.let {
            Taxpayer(it.getString("name"), it.getString("tin"), it.getString("branch"))
        }

    /** With `receipt_refused`: everything that is wrong with the receipt. */
    public val problems: List<Problem>
        get() = (details.optJSONArray("problems") ?: JSONArray())
            .objects { Problem(it.getString("message"), it.text("rule")) }

    /** The FDMS rule it would break, such as `RCPT013`. */
    public val rule: String? get() = details.text("rule")

    /** The receipt it is about. */
    public val receiptGlobalNo: Int? get() = details.int("receiptGlobalNo")

    /** The HTTP status that FDMS answered with. */
    public val fdmsStatus: Int? get() = details.int("fdmsStatus")

    /** FDMS's own error code, or empty if it gave none. */
    public val fdmsCode: String? get() = details.text("fdmsCode")

    /** One thing that is wrong with a receipt. */
    public class Problem internal constructor(
        public val message: String,
        /** The FDMS rule it would break. */
        public val rule: String?,
    )
}
