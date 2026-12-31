package zw.tela

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import java.security.GeneralSecurityException
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.ProviderException
import java.security.Signature
import java.security.spec.ECGenParameterSpec

/**
 * A device's signing key, made and kept in the Android Keystore. Nobody can read the
 * private key, not even this app, so it can't be copied to another phone or backed up.
 *
 * Uninstalling the app or clearing its data deletes the key. The device then has to be
 * registered with ZIMRA again.
 */
public class KeystoreKey private constructor(
    private val privateKey: PrivateKey,
    private val publicKey: ByteArray,
) {
    /** What keeps the key from being read. */
    public enum class Location {
        /** A separate security chip. */
        STRONGBOX,

        /** The secure part of the phone's main processor. */
        SECURE_HARDWARE,

        /** Only Android itself. Some old or cheap phones, and emulators, have nothing better. */
        SOFTWARE,
    }

    public val location: Location = run {
        val info = KeyFactory.getInstance(privateKey.algorithm, KEYSTORE)
            .getKeySpec(privateKey, KeyInfo::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            when (info.securityLevel) {
                KeyProperties.SECURITY_LEVEL_STRONGBOX -> Location.STRONGBOX
                KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT,
                KeyProperties.SECURITY_LEVEL_UNKNOWN_SECURE,
                -> Location.SECURE_HARDWARE
                else -> Location.SOFTWARE
            }
        } else {
            // Before Android 12, a phone doesn't say which kind of hardware it is.
            @Suppress("DEPRECATION")
            if (info.isInsideSecureHardware) Location.SECURE_HARDWARE else Location.SOFTWARE
        }
    }

    // `crates/ffi/src/keystore.rs` calls the next three by name.

    /** The public key, as DER `SubjectPublicKeyInfo`. */
    public fun publicKey(): ByteArray = publicKey.clone()

    public fun isInHardware(): Boolean = location != Location.SOFTWARE

    /** Signs a SHA-256 [digest] as it is, without hashing it again. Returns DER. */
    public fun sign(digest: ByteArray): ByteArray = Signature.getInstance("NONEwithECDSA").run {
        initSign(privateKey)
        update(digest)
        sign()
    }

    public companion object {
        private const val KEYSTORE = "AndroidKeyStore"

        /** Opens the key with this name, or returns null if there is none. */
        public fun open(alias: String): KeystoreKey? {
            val store = store()
            val privateKey = store.getKey(alias, null) as PrivateKey? ?: return null
            return KeystoreKey(privateKey, store.getCertificate(alias).publicKey.encoded)
        }

        /**
         * Makes a new P-256 key, in the phone's security chip if it has one that works. It
         * never replaces a key, since that could be a device's only one.
         */
        @Synchronized
        public fun create(alias: String): KeystoreKey {
            // The Keystore itself would replace it without a word.
            check(!store().containsAlias(alias)) { "there is already a key named $alias" }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                try {
                    return generate(alias, strongBox = true)
                } catch (_: ProviderException) {
                    // No such chip, or it can't make this kind of key.
                } catch (_: GeneralSecurityException) {
                    // It made the key but can't sign with it.
                }
                // Nothing has used this key yet: it was made just now, and not returned.
                store().deleteEntry(alias)
            }
            return generate(alias, strongBox = false)
        }

        private fun generate(alias: String, strongBox: Boolean): KeystoreKey {
            val spec = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
                .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                // Tela hashes by itself, once.
                .setDigests(KeyProperties.DIGEST_NONE)
            if (strongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                spec.setIsStrongBoxBacked(true)
            }
            KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, KEYSTORE).run {
                initialize(spec.build())
                generateKeyPair()
            }
            // Read back, so that a device is never tied to a key that was not saved, and
            // tried out, because registering with a key that can't sign wastes the
            // activation key.
            val key = checkNotNull(open(alias)) { "the new key was not saved" }
            key.sign(ByteArray(32) { it.toByte() })
            return key
        }

        private fun store(): KeyStore = KeyStore.getInstance(KEYSTORE).apply { load(null) }
    }
}
