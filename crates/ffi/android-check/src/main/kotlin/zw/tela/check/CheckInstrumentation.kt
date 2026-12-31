package zw.tela.check

import android.app.Activity
import android.app.Instrumentation
import android.os.Bundle

/** Runs the same check for `test.sh`, without the screen. */
class CheckInstrumentation : Instrumentation() {
    override fun onCreate(arguments: Bundle?) {
        super.onCreate(arguments)
        start()
    }

    override fun onStart() {
        val report = check(targetContext)
        finish(Activity.RESULT_OK, Bundle().apply { putString("report", report) })
    }
}
