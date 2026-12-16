package com.unstablevs.companion

import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification

/**
 * Milestone 4 scaffold: listens to active Android notifications and forwards them
 * (with RemoteInput reply handles) to the Windows host over an ADB reverse tunnel.
 */
class NotificationBridgeService : NotificationListenerService() {
    override fun onNotificationPosted(sbn: StatusBarNotification) {
        // Implemented in Milestone 4.
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        // Implemented in Milestone 4.
    }
}
