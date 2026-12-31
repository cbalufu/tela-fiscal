package zw.tela

/** What Rust calls while Tela is open, by name and on any thread. */
internal class Host(private val keys: String, private val log: (String) -> Unit) {
    fun openKey(device: Long): KeystoreKey? = KeystoreKey.open(alias(device))

    fun createKey(device: Long): KeystoreKey = KeystoreKey.create(alias(device))

    fun log(text: String) = log.invoke(text)

    private fun alias(device: Long) = "$keys-$device"
}
