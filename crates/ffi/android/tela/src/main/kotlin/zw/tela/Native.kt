package zw.tela

/** The Rust side is in `crates/ffi/src/android.rs`. */
internal object Native {
    init {
        System.loadLibrary("tela_fiscal_ffi")
    }

    /** Returns a number for the opened service. [address] and [root] are for a stand-in. */
    @JvmStatic
    external fun open(host: Host, folder: String, address: String?, root: String?): Long

    /** Returns JSON with the `status` and the `body` of the answer. */
    @JvmStatic
    external fun call(tela: Long, method: String, path: String, key: String?, body: String?): String

    @JvmStatic
    external fun close(tela: Long)
}
