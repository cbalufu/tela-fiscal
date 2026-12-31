package zw.tela.check

import zw.tela.KeystoreKey

/** The Rust side is in `crates/ffi/src/android.rs`. */
object TelaCheck {
    init {
        System.loadLibrary("tela_fiscal_ffi")
    }

    /**
     * Signs a made-up receipt with [key], in an empty [folder], and returns what to show.
     * Throws a [RuntimeException] that says why if the check doesn't pass.
     */
    @JvmStatic
    external fun run(folder: String, key: KeystoreKey): String
}
