package zw.tela.check

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.os.Bundle
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.concurrent.thread

/** One screen: sign the receipt, show the result, copy it. */
class CheckActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val padding = (24 * resources.displayMetrics.density).toInt()
        val result = TextView(this).apply {
            text = "Signs a made-up receipt on this phone. Turn on airplane mode first."
            textSize = 16f
            setPadding(0, padding, 0, padding)
            setTextIsSelectable(true)
        }
        val copy = Button(this).apply {
            text = "Copy result"
            visibility = View.GONE
            setOnClickListener {
                getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("Tela check", result.text))
            }
        }
        val sign = Button(this).apply {
            text = "Sign a receipt"
            setOnClickListener {
                isEnabled = false
                copy.visibility = View.GONE
                result.text = "Signing…"
                thread {
                    val report = check(this@CheckActivity)
                    runOnUiThread {
                        result.text = report
                        isEnabled = true
                        copy.visibility = View.VISIBLE
                    }
                }
            }
        }
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padding, padding, padding, padding)
            addView(sign)
            addView(result)
            addView(copy)
        }
        setContentView(
            ScrollView(this).apply {
                // Keeps clear of the status bar and the title.
                fitsSystemWindows = true
                addView(column)
            },
        )
    }
}
