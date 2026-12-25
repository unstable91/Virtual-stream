package com.unstablevs.companion

import android.app.Activity
import android.app.ActivityOptions
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import java.io.File

/**
 * Translucent trampoline launched on the target virtual display by the Windows host to:
 * 1. Share one or more drag-and-dropped files via Android's native ACTION_SEND / ACTION_SEND_MULTIPLE
 *    chooser right inside the virtual display window.
 * 2. Place a Windows clipboard image (PNG) onto Android's ClipboardManager as a content:// URI
 *    (runs once window focus is acquired so Android 10–16 always grants clipboard write access).
 */
class ShareTrampolineActivity : Activity() {

    companion object {
        const val EXTRA_ACTION = "uvs_action"
        const val EXTRA_FILES = "uvs_files"
        const val EXTRA_FILE = "uvs_file"
        const val EXTRA_SAVED_DIR = "uvs_saved_dir"

        const val ACTION_SHARE = "share"
        const val ACTION_PASTE_IMAGE = "paste_image"
    }

    private var dispatched = false
    private val mainHandler = Handler(Looper.getMainLooper())

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        // Ensure shared staging directory exists with this app's UID ownership.
        getExternalFilesDir("shared")?.mkdirs()

        val action = intent?.getStringExtra(EXTRA_ACTION) ?: ACTION_SHARE
        if (action == ACTION_PASTE_IMAGE) {
            // Wait briefly for window focus (Android 10+ clipboard requirement), with fallback.
            mainHandler.postDelayed({ dispatchOnce() }, 180)
        } else {
            dispatchOnce()
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && !dispatched) {
            dispatchOnce()
        }
    }

    override fun onDestroy() {
        mainHandler.removeCallbacksAndMessages(null)
        super.onDestroy()
    }

    private fun dispatchOnce() {
        if (dispatched) return
        dispatched = true
        mainHandler.removeCallbacksAndMessages(null)

        val action = intent?.getStringExtra(EXTRA_ACTION) ?: ACTION_SHARE
        when (action) {
            ACTION_PASTE_IMAGE -> handlePasteImage()
            else -> handleShareFiles()
        }
        finish()
        @Suppress("DEPRECATION")
        overridePendingTransition(0, 0)
    }

    private fun resolveStagedFile(name: String): File? {
        if (name.isEmpty() || name.contains('/') || name.contains('\\') || name == "." || name == "..") {
            return null
        }
        val roots = listOfNotNull(
            getExternalFilesDir("shared"),
            File(filesDir, "shared"),
        )
        for (root in roots) {
            val f = File(root, name)
            if (f.exists() && f.isFile) {
                return f
            }
        }
        return null
    }

    private fun parseRequestedNames(): List<String> {
        val list = mutableListOf<String>()
        val pipeList = intent?.getStringExtra(EXTRA_FILES)
        if (!pipeList.isNullOrEmpty()) {
            for (part in pipeList.split('|')) {
                val trimmed = part.trim()
                if (trimmed.isNotEmpty()) list.add(trimmed)
            }
        }
        val single = intent?.getStringExtra(EXTRA_FILE)?.trim()
        if (!single.isNullOrEmpty() && !list.contains(single)) {
            list.add(single)
        }
        return list
    }

    private fun handlePasteImage() {
        val name = parseRequestedNames().firstOrNull() ?: return
        val file = resolveStagedFile(name) ?: return
        val uri = ShareFileProvider.uriForFileName(file.name)
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        try {
            val clip = ClipData.newUri(contentResolver, "UnstableVS Image", uri)
            cm.setPrimaryClip(clip)
        } catch (_: Throwable) {
            // Fall back silently if OEM blocks background clipboard write.
        }
    }

    private fun handleShareFiles() {
        val names = parseRequestedNames()
        val staged = names.mapNotNull { resolveStagedFile(it) }
        if (staged.isEmpty()) {
            return
        }

        val uris = ArrayList<Uri>(staged.size)
        val mimes = ArrayList<String>(staged.size)
        for (f in staged) {
            uris.add(ShareFileProvider.uriForFileName(f.name))
            mimes.add(ShareFileProvider.mimeTypeForName(f.name))
        }

        val commonMime = computeCommonMime(mimes)
        val sendIntent = if (uris.size == 1) {
            Intent(Intent.ACTION_SEND).apply {
                type = commonMime
                putExtra(Intent.EXTRA_STREAM, uris[0])
                clipData = ClipData.newUri(contentResolver, staged[0].name, uris[0])
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        } else {
            Intent(Intent.ACTION_SEND_MULTIPLE).apply {
                type = commonMime
                putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
                val cd = ClipData.newUri(contentResolver, staged[0].name, uris[0])
                for (i in 1 until uris.size) {
                    cd.addItem(ClipData.Item(uris[i]))
                }
                clipData = cd
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        }

        val title = if (staged.size == 1) {
            "Share ${staged[0].name}"
        } else {
            "Share ${staged.size} files"
        }
        val chooser = Intent.createChooser(sendIntent, title).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }

        val savedDir = intent?.getStringExtra(EXTRA_SAVED_DIR)
        if (!savedDir.isNullOrEmpty()) {
            val toastMsg = if (staged.size == 1) {
                "Saved ${staged[0].name} to $savedDir"
            } else {
                "Saved ${staged.size} files to $savedDir"
            }
            Toast.makeText(applicationContext, toastMsg, Toast.LENGTH_SHORT).show()
        }

        val options = buildSameDisplayOptions()
        try {
            if (options != null) {
                startActivity(chooser, options)
            } else {
                startActivity(chooser)
            }
        } catch (_: Throwable) {
            try {
                startActivity(chooser)
            } catch (_: Throwable) {
                // Saved copy in Downloads/UnstableVS is still available.
            }
        }
    }

    private fun buildSameDisplayOptions(): Bundle? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return null
        val displayId = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            display?.displayId ?: return null
        } else {
            @Suppress("DEPRECATION")
            windowManager?.defaultDisplay?.displayId ?: return null
        }
        return ActivityOptions.makeBasic().setLaunchDisplayId(displayId).toBundle()
    }

    private fun computeCommonMime(mimes: List<String>): String {
        if (mimes.isEmpty()) return "*/*"
        val distinct = mimes.distinct()
        if (distinct.size == 1) return distinct[0]
        val prefixes = distinct.map { it.substringBefore('/', "") }.distinct()
        return if (prefixes.size == 1 && prefixes[0].isNotEmpty()) {
            "${prefixes[0]}/*"
        } else {
            "*/*"
        }
    }
}
