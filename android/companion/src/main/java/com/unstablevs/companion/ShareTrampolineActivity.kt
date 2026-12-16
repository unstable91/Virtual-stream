package com.unstablevs.companion

import android.app.Activity
import android.os.Bundle

/**
 * Milestone 3 scaffold: launched on the target virtual display to dispatch ACTION_SEND
 * with a content:// URI to the active Android app window.
 */
class ShareTrampolineActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Implemented in Milestone 3.
        finish()
    }
}
