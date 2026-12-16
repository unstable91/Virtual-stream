package com.unstablevs.companion

import android.app.Notification
import android.os.Handler
import android.os.Looper
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import java.util.concurrent.CopyOnWriteArrayList

data class LiveNotif(
    val key: String,
    val packageName: String,
    val appName: String,
    val title: String,
    val text: String,
    val postTime: Long,
    val clearable: Boolean,
)

/**
 * In-process live notification store shared between [NotificationBridgeService]
 * and [HomeActivity] so notifications appear instantaneously inside the Virtual Phone shade.
 */
object NotificationStore {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val listeners = CopyOnWriteArrayList<() -> Unit>()

    @Volatile
    var serviceRef: NotificationBridgeService? = null

    @Volatile
    var items: List<LiveNotif> = emptyList()
        private set

    fun update(newItems: List<LiveNotif>) {
        items = newItems
        mainHandler.post {
            for (cb in listeners) {
                cb()
            }
        }
    }

    fun addListener(cb: () -> Unit) {
        listeners.add(cb)
    }

    fun removeListener(cb: () -> Unit) {
        listeners.remove(cb)
    }

    fun dismiss(key: String) {
        try {
            serviceRef?.cancelNotification(key)
        } catch (_: Throwable) {
        }
    }

    fun clearAll() {
        try {
            serviceRef?.cancelAllNotifications()
        } catch (_: Throwable) {
        }
    }

    fun refreshNow() {
        serviceRef?.syncActive()
    }
}

class NotificationBridgeService : NotificationListenerService() {

    override fun onListenerConnected() {
        super.onListenerConnected()
        NotificationStore.serviceRef = this
        syncActive()
    }

    override fun onListenerDisconnected() {
        if (NotificationStore.serviceRef === this) {
            NotificationStore.serviceRef = null
        }
        super.onListenerDisconnected()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        NotificationStore.serviceRef = this
        syncActive()
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        NotificationStore.serviceRef = this
        syncActive()
    }

    fun syncActive() {
        val raw = try {
            activeNotifications
        } catch (_: Throwable) {
            null
        } ?: return

        val pm = packageManager
        val list = ArrayList<LiveNotif>(raw.size)
        val seenKeys = HashSet<String>()

        for (sbn in raw) {
            if (sbn.packageName == packageName) continue
            val notif = sbn.notification ?: continue
            // Skip group summary duplicates if empty
            val extras = notif.extras
            val title = extras?.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim().orEmpty()
            val text = (extras?.getCharSequence(Notification.EXTRA_BIG_TEXT)
                ?: extras?.getCharSequence(Notification.EXTRA_TEXT))
                ?.toString()?.trim().orEmpty()
            if (title.isEmpty() && text.isEmpty()) continue
            if (!seenKeys.add(sbn.key)) continue

            val appName = try {
                val ai = pm.getApplicationInfo(sbn.packageName, 0)
                pm.getApplicationLabel(ai).toString()
            } catch (_: Throwable) {
                sbn.packageName.substringAfterLast('.')
            }

            list.add(
                LiveNotif(
                    key = sbn.key,
                    packageName = sbn.packageName,
                    appName = appName,
                    title = if (title.isEmpty()) appName else title,
                    text = text,
                    postTime = sbn.postTime,
                    clearable = sbn.isClearable,
                )
            )
        }
        list.sortByDescending { it.postTime }
        NotificationStore.update(list)
    }
}
