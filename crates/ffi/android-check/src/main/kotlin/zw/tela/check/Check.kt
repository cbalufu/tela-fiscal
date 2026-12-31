package zw.tela.check

import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import java.io.File
import zw.tela.KeystoreKey

private const val KEY_NAME = "tela-check"

/**
 * Runs the check and returns what to show. The key stays on the phone, so that the next
 * run shows whether it outlives the app and a restart.
 */
fun check(context: Context): String {
    val folder = File(context.cacheDir, "check")
    val start = SystemClock.elapsedRealtime()
    val outcome = try {
        folder.deleteRecursively()
        folder.mkdirs()
        val kept = KeystoreKey.open(KEY_NAME)
        val key = kept ?: KeystoreKey.create(KEY_NAME)
        check(runCatching { KeystoreKey.create(KEY_NAME) }.isFailure) { "a key was replaced" }
        val ready = SystemClock.elapsedRealtime()
        val report = TelaCheck.run(folder.path, key)
        val signed = SystemClock.elapsedRealtime() - ready
        val origin = if (kept == null) "made just now" else "kept from an earlier run"
        "PASSED\n\nKey\n${key.location}, $origin\n\n$report\n\nEngine and signature\n$signed ms"
    } catch (error: Exception) {
        "FAILED\n\n$error"
    } catch (error: LinkageError) {
        "FAILED\n\nTela's library didn't load: ${error.message}"
    } finally {
        folder.deleteRecursively()
    }
    val took = SystemClock.elapsedRealtime() - start
    val airplane =
        Settings.Global.getInt(context.contentResolver, Settings.Global.AIRPLANE_MODE_ON, 0) != 0
    return "$outcome\n\nAirplane mode\n${if (airplane) "On" else "Off"}\n\n" +
        "Android ${Build.VERSION.RELEASE}, $took ms"
}
