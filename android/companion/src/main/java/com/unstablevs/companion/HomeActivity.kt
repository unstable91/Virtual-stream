package com.unstablevs.companion

import android.app.Activity
import android.app.ActivityOptions
import android.app.AlertDialog
import android.app.WallpaperManager
import android.appwidget.AppWidgetHost
import android.appwidget.AppWidgetHostView
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProviderInfo
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.media.AudioManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.BaseAdapter
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.GridView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.TextClock
import android.widget.TextView
import android.widget.Toast
import java.util.Locale
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Clean, authentic Android phone home screen running inside the UnstableVS virtual display:
 * - Full-bleed phone wallpaper (uses device wallpaper when readable, sleek dark aurora fallback)
 * - Clean minimal phone status bar (swipe down for realme/Android-style Control Center & Notifications)
 * - Real Android AppWidgetHost (hosts actual Clock, Weather, Google, Spotify, YouTube widgets!)
 * - Borderless app icons directly on the wallpaper + floating bottom dock
 * - Swipe-up frosted App Drawer with instant keyboard search & long-press Pin/Unpin
 */
class HomeActivity : Activity() {

    private companion object {
        const val APPWIDGET_HOST_ID = 0x5556_5301
        const val REQ_BIND_WIDGET = 4101
        const val REQ_CONFIG_WIDGET = 4102
    }

    private data class AppEntry(
        val packageName: String,
        val label: String,
        val icon: Drawable,
    )

    private lateinit var prefs: SharedPreferences
    private lateinit var audioManager: AudioManager
    private lateinit var appWidgetManager: AppWidgetManager
    private lateinit var appWidgetHost: AppWidgetHost
    private val mainHandler = Handler(Looper.getMainLooper())

    private var allApps: List<AppEntry> = emptyList()
    private var filteredApps: List<AppEntry> = emptyList()
    private var homePackages: MutableList<String> = mutableListOf()
    private var dockPackages: MutableList<String> = mutableListOf()
    private var widgetIds: MutableList<Int> = mutableListOf()
    private var pendingConfigWidgetId: Int = AppWidgetManager.INVALID_APPWIDGET_ID
    private var drawerQuery = ""

    // Root views
    private lateinit var rootFrame: FrameLayout
    private lateinit var wallpaperImage: ImageView
    private lateinit var homeContentScroll: ScrollView
    private lateinit var widgetsSlot: LinearLayout
    private lateinit var fallbackClockContainer: LinearLayout
    private lateinit var homeIconsGrid: LinearLayout
    private lateinit var dockRow: LinearLayout

    // Overlays
    private lateinit var drawerOverlay: LinearLayout
    private lateinit var shadeOverlay: LinearLayout

    // Status bar
    private lateinit var statusNotifDot: View
    private lateinit var statusNetText: TextView
    private lateinit var statusBattText: TextView

    // Drawer views
    private lateinit var drawerSearch: EditText
    private lateinit var drawerGrid: GridView
    private lateinit var drawerAdapter: DrawerGridAdapter

    // Shade views
    private lateinit var shadeBattText: TextView
    private lateinit var shadeVolSeek: SeekBar
    private lateinit var shadeVolPct: TextView
    private lateinit var shadeMuteCircle: TextView
    private lateinit var shadeMuteLabel: TextView
    private lateinit var shadeRingerCircle: TextView
    private lateinit var shadeRingerLabel: TextView
    private lateinit var shadeNotifHeader: TextView
    private lateinit var shadeNotifList: LinearLayout

    // Touch gesture state
    private var gestureStartX = 0f
    private var gestureStartY = 0f

    private val notifListener: () -> Unit = { refreshNotificationsUi() }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            updateBatteryUi(intent)
        }
    }

    private val periodicRefresh = object : Runnable {
        override fun run() {
            updateBatteryUi(null)
            updateNetworkUi()
            updateAudioUi()
            mainHandler.postDelayed(this, 6000)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS)
        prefs = getSharedPreferences("uvs_clean_home_v2", Context.MODE_PRIVATE)
        audioManager = getSystemService(Context.AUDIO_SERVICE) as AudioManager
        appWidgetManager = AppWidgetManager.getInstance(this)
        appWidgetHost = AppWidgetHost(this, APPWIDGET_HOST_ID)

        buildUi()
        loadWallpaper()
        loadSavedWidgetsOrDefaults()
        loadAppsAsync()

        NotificationStore.addListener(notifListener)
        NotificationStore.refreshNow()
        refreshNotificationsUi()
    }

    override fun onStart() {
        super.onStart()
        try {
            appWidgetHost.startListening()
        } catch (_: Throwable) {
        }
    }

    override fun onStop() {
        try {
            appWidgetHost.stopListening()
        } catch (_: Throwable) {
        }
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        try {
            registerReceiver(batteryReceiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        } catch (_: Throwable) {
        }
        updateBatteryUi(null)
        updateNetworkUi()
        updateAudioUi()
        NotificationStore.refreshNow()
        refreshNotificationsUi()
        mainHandler.removeCallbacks(periodicRefresh)
        mainHandler.postDelayed(periodicRefresh, 5000)
    }

    override fun onPause() {
        super.onPause()
        mainHandler.removeCallbacks(periodicRefresh)
        try {
            unregisterReceiver(batteryReceiver)
        } catch (_: Throwable) {
        }
    }

    override fun onDestroy() {
        NotificationStore.removeListener(notifListener)
        super.onDestroy()
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        when {
            shadeOverlay.visibility == View.VISIBLE -> setShadeVisible(false)
            drawerOverlay.visibility == View.VISIBLE -> setDrawerVisible(false)
            else -> {
                // Stay on Virtual Phone Home
            }
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_BIND_WIDGET) {
            val id = data?.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
                ?: AppWidgetManager.INVALID_APPWIDGET_ID
            if (resultCode == RESULT_OK && id != AppWidgetManager.INVALID_APPWIDGET_ID) {
                completeWidgetAdd(id)
            } else if (id != AppWidgetManager.INVALID_APPWIDGET_ID) {
                appWidgetHost.deleteAppWidgetId(id)
            }
        } else if (requestCode == REQ_CONFIG_WIDGET) {
            val id = pendingConfigWidgetId
            pendingConfigWidgetId = AppWidgetManager.INVALID_APPWIDGET_ID
            if (id != AppWidgetManager.INVALID_APPWIDGET_ID) {
                if (resultCode == RESULT_OK) {
                    if (!widgetIds.contains(id)) {
                        widgetIds.add(id)
                        saveWidgetIds()
                    }
                    rebuildWidgetsView()
                } else {
                    appWidgetHost.deleteAppWidgetId(id)
                }
            }
        }
    }

    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                gestureStartX = ev.rawX
                gestureStartY = ev.rawY
            }
            MotionEvent.ACTION_UP -> {
                val dy = ev.rawY - gestureStartY
                val dx = ev.rawX - gestureStartX
                if (abs(dy) > dp(64) && abs(dy) > abs(dx) * 1.4f) {
                    if (shadeOverlay.visibility == View.VISIBLE && dy < 0) {
                        setShadeVisible(false)
                        return true
                    }
                    if (drawerOverlay.visibility == View.VISIBLE && dy > 0 && !drawerGrid.canScrollVertically(-1)) {
                        setDrawerVisible(false)
                        return true
                    }
                    if (drawerOverlay.visibility != View.VISIBLE && shadeOverlay.visibility != View.VISIBLE) {
                        if (dy > 0 && gestureStartY < dp(240)) {
                            setShadeVisible(true)
                            return true
                        }
                        if (dy < 0 && !homeContentScroll.canScrollVertically(1)) {
                            setDrawerVisible(true)
                            return true
                        }
                    }
                }
            }
        }
        return super.dispatchTouchEvent(ev)
    }

    // ── Build Clean Phone UI ─────────────────────────────────────────────────

    private fun buildUi() {
        rootFrame = FrameLayout(this).apply {
            // Sleek dark phone aurora wallpaper fallback
            background = GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                intArrayOf(
                    Color.parseColor("#0D152E"),
                    Color.parseColor("#14224A"),
                    Color.parseColor("#0D1426"),
                    Color.parseColor("#080B14"),
                ),
            )
        }

        // Full-bleed wallpaper image layer (populated if device wallpaper is readable)
        wallpaperImage = ImageView(this).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            visibility = View.GONE
        }
        rootFrame.addView(wallpaperImage)

        // Subtle dark readability scrim (barely noticeable, keeps white icon labels crisp)
        val scrim = View(this).apply {
            background = GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                intArrayOf(
                    Color.parseColor("#44000000"),
                    Color.parseColor("#18000000"),
                    Color.parseColor("#55000000"),
                ),
            )
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }
        rootFrame.addView(scrim)

        // Main clean phone home column
        val homeColumn = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            setOnLongClickListener {
                showHomeMenuDialog()
                true
            }
        }

        homeColumn.addView(buildStatusBar())

        homeContentScroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
            isFillViewport = true
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
        }

        val homeCanvas = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(10), dp(16), dp(8))
            setOnLongClickListener {
                showHomeMenuDialog()
                true
            }
        }

        // Clean borderless fallback clock (only visible if user has no real Android widgets placed)
        fallbackClockContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(6), dp(16), dp(6), dp(20))
            setOnLongClickListener {
                showHomeMenuDialog()
                true
            }
        }
        fallbackClockContainer.addView(TextClock(this).apply {
            format12Hour = "h:mm"
            format24Hour = "HH:mm"
            textSize = 54f
            typeface = Typeface.create("sans-serif-thin", Typeface.NORMAL)
            setTextColor(Color.WHITE)
            setShadowLayer(6f, 0f, 2f, Color.parseColor("#66000000"))
        })
        fallbackClockContainer.addView(TextClock(this).apply {
            format12Hour = "EEEE, MMM d"
            format24Hour = "EEEE, MMM d"
            textSize = 15f
            typeface = Typeface.create("sans-serif", Typeface.NORMAL)
            setTextColor(Color.parseColor("#E5ECFF"))
            setShadowLayer(4f, 0f, 1f, Color.parseColor("#66000000"))
        })
        homeCanvas.addView(fallbackClockContainer)

        // Real Android AppWidgetHost slot (hosts actual realme Weather, Clock, Google, Spotify widgets!)
        widgetsSlot = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        homeCanvas.addView(widgetsSlot)

        // Flexible breathing room like a real phone wallpaper
        val flexSpacer = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(1, 0, 1f)
            setOnLongClickListener {
                showHomeMenuDialog()
                true
            }
        }
        homeCanvas.addView(flexSpacer)

        // Clean borderless Home Screen App Icons directly over the wallpaper (4 cols)
        homeIconsGrid = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, dp(8), 0, dp(6))
        }
        homeCanvas.addView(homeIconsGrid)

        homeContentScroll.addView(homeCanvas)
        homeColumn.addView(homeContentScroll)

        // Subtle swipe-up App Drawer indicator chevron
        val swipeHint = TextView(this).apply {
            text = "⌃"
            textSize = 15f
            gravity = Gravity.CENTER
            setTextColor(Color.parseColor("#88FFFFFF"))
            setPadding(0, dp(2), 0, dp(2))
            setOnClickListener { setDrawerVisible(true) }
        }
        homeColumn.addView(swipeHint)

        // Clean borderless floating 5-icon Phone Dock at the bottom
        dockRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            setPadding(dp(14), dp(4), dp(14), dp(14))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        homeColumn.addView(dockRow)

        rootFrame.addView(homeColumn)

        // Swipe-up frosted App Drawer overlay
        drawerOverlay = buildAppDrawerOverlay()
        drawerOverlay.visibility = View.GONE
        rootFrame.addView(drawerOverlay)

        // Swipe-down realme/Android-style Control Center & Notification Shade overlay
        shadeOverlay = buildControlShadeOverlay()
        shadeOverlay.visibility = View.GONE
        rootFrame.addView(shadeOverlay)

        setContentView(rootFrame)
    }

    private fun buildStatusBar(): View {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(18), dp(8), dp(18), dp(4))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
            setOnClickListener { setShadeVisible(true) }
        }

        bar.addView(TextClock(this).apply {
            format12Hour = "h:mm"
            format24Hour = "HH:mm"
            textSize = 13f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.WHITE)
            setShadowLayer(3f, 0f, 1f, Color.parseColor("#66000000"))
        })

        statusNotifDot = View(this).apply {
            background = circleBg("#60A5FA")
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(dp(6), dp(6)).apply {
                marginStart = dp(6)
            }
        }
        bar.addView(statusNotifDot)

        bar.addView(View(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
        })

        statusNetText = TextView(this).apply {
            text = "5G"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            setTextColor(Color.parseColor("#E5ECFF"))
            setShadowLayer(3f, 0f, 1f, Color.parseColor("#66000000"))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(8) }
        }
        bar.addView(statusNetText)

        statusBattText = TextView(this).apply {
            text = "--%"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.WHITE)
            setShadowLayer(3f, 0f, 1f, Color.parseColor("#66000000"))
        }
        bar.addView(statusBattText)

        return bar
    }

    // ── Swipe-Up Clean App Drawer (Pixel / realme UI style) ──────────────────

    private fun buildAppDrawerOverlay(): LinearLayout {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#EB0B101E"))
            setPadding(dp(14), dp(10), dp(14), dp(8))
            isClickable = true
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        // Top drag handle pill (tap to close)
        val handleWrap = FrameLayout(this).apply {
            setPadding(0, dp(4), 0, dp(10))
            setOnClickListener { setDrawerVisible(false) }
        }
        handleWrap.addView(View(this).apply {
            background = pillBg("#55FFFFFF", 3)
            layoutParams = FrameLayout.LayoutParams(dp(38), dp(4), Gravity.CENTER)
        })
        root.addView(handleWrap)

        // Minimal clean search pill + Add Widget shortcut
        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, 0, 0, dp(12))
        }
        drawerSearch = EditText(this).apply {
            hint = "Search apps"
            setHintTextColor(Color.parseColor("#8A96B0"))
            setTextColor(Color.WHITE)
            textSize = 14f
            isSingleLine = true
            background = pillBg("#26FFFFFF", 22)
            setPadding(dp(16), dp(9), dp(16), dp(9))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                    drawerQuery = s?.toString()?.trim().orEmpty()
                    applyDrawerFilter()
                }
                override fun afterTextChanged(s: Editable?) {}
            })
        }
        topBar.addView(drawerSearch)

        val widgetBtn = TextView(this).apply {
            text = "+ Widget"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#DBEAFE"))
            background = pillBg("#2E3B61", 18)
            setPadding(dp(12), dp(9), dp(12), dp(9))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginStart = dp(8) }
            setOnClickListener {
                setDrawerVisible(false)
                showWidgetPickerDialog()
            }
        }
        topBar.addView(widgetBtn)
        root.addView(topBar)

        drawerAdapter = DrawerGridAdapter()
        drawerGrid = GridView(this).apply {
            numColumns = 4
            verticalSpacing = dp(14)
            horizontalSpacing = dp(4)
            stretchMode = GridView.STRETCH_COLUMN_WIDTH
            isVerticalScrollBarEnabled = false
            adapter = drawerAdapter
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
            setOnItemClickListener { _, _, position, _ ->
                filteredApps.getOrNull(position)?.let { launchAppOnCurrentDisplay(it.packageName) }
            }
            setOnItemLongClickListener { _, _, position, _ ->
                filteredApps.getOrNull(position)?.let { showAppActionMenu(it) }
                true
            }
        }
        root.addView(drawerGrid)

        return root
    }

    // ── Swipe-Down Clean Phone Control Menu & Notification Shade ─────────────

    private fun buildControlShadeOverlay(): LinearLayout {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F00A0F1D"))
            setPadding(dp(18), dp(12), dp(18), dp(12))
            isClickable = true
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        // Top phone-style time, date & battery header
        val hdr = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(2), 0, dp(14))
        }
        val clockCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        clockCol.addView(TextClock(this).apply {
            format12Hour = "h:mm"
            format24Hour = "HH:mm"
            textSize = 26f
            typeface = Typeface.create("sans-serif-light", Typeface.BOLD)
            setTextColor(Color.WHITE)
        })
        clockCol.addView(TextClock(this).apply {
            format12Hour = "EEE, MMM d"
            format24Hour = "EEE, MMM d"
            textSize = 12f
            setTextColor(Color.parseColor("#9AA7C2"))
        })
        hdr.addView(clockCol)

        shadeBattText = TextView(this).apply {
            text = "--%"
            textSize = 13f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#86EFAC"))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(12) }
        }
        hdr.addView(shadeBattText)

        hdr.addView(TextView(this).apply {
            text = "⚙"
            textSize = 18f
            gravity = Gravity.CENTER
            setTextColor(Color.parseColor("#CBD5E1"))
            background = circleBg("#22FFFFFF")
            layoutParams = LinearLayout.LayoutParams(dp(34), dp(34))
            setOnClickListener {
                setShadeVisible(false)
                launchSettingsAction(Settings.ACTION_SETTINGS)
            }
        })
        root.addView(hdr)

        // realme UI-style 4x2 Circular Quick Settings Grid
        val qsRow1 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 0, 0, dp(12))
        }
        val (wifiBtn, _, _) = circleQuickTile("📶", "Wi-Fi", active = true) {
            setShadeVisible(false)
            launchSettingsAction(Settings.ACTION_WIFI_SETTINGS)
        }
        val (btBtn, _, _) = circleQuickTile("ᛒ", "Bluetooth", active = false) {
            setShadeVisible(false)
            launchSettingsAction(Settings.ACTION_BLUETOOTH_SETTINGS)
        }
        val (muteBtn, muteCircle, muteLbl) = circleQuickTile("🔊", "Sound", active = true) {
            toggleMediaMute()
        }
        shadeMuteCircle = muteCircle
        shadeMuteLabel = muteLbl
        val (ringBtn, ringCircle, ringLbl) = circleQuickTile("🔔", "Ring", active = true) {
            cycleRingerMode()
        }
        shadeRingerCircle = ringCircle
        shadeRingerLabel = ringLbl
        qsRow1.addView(wifiBtn)
        qsRow1.addView(btBtn)
        qsRow1.addView(muteBtn)
        qsRow1.addView(ringBtn)
        root.addView(qsRow1)

        val qsRow2 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 0, 0, dp(14))
        }
        val (prevBtn, _, _) = circleQuickTile("⏮", "Previous", active = false) {
            sendMediaKey(KeyEvent.KEYCODE_MEDIA_PREVIOUS)
        }
        val (playBtn, _, _) = circleQuickTile("⏯", "Play/Pause", active = true) {
            sendMediaKey(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE)
        }
        val (nextBtn, _, _) = circleQuickTile("⏭", "Next", active = false) {
            sendMediaKey(KeyEvent.KEYCODE_MEDIA_NEXT)
        }
        val (addWBtn, _, _) = circleQuickTile("＋", "Widgets", active = false) {
            setShadeVisible(false)
            showWidgetPickerDialog()
        }
        qsRow2.addView(prevBtn)
        qsRow2.addView(playBtn)
        qsRow2.addView(nextBtn)
        qsRow2.addView(addWBtn)
        root.addView(qsRow2)

        // Clean pill Media Volume Slider
        val volPill = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pillBg("#1EFFFFFF", 20)
            setPadding(dp(14), dp(6), dp(14), dp(6))
        }
        volPill.addView(TextView(this).apply {
            text = "🔊"
            textSize = 14f
        })
        shadeVolSeek = SeekBar(this).apply {
            max = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
            progress = audioManager.getStreamVolume(AudioManager.STREAM_MUSIC)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                override fun onProgressChanged(sb: SeekBar?, progress: Int, fromUser: Boolean) {
                    if (fromUser) {
                        try {
                            audioManager.setStreamVolume(AudioManager.STREAM_MUSIC, progress, 0)
                        } catch (_: Throwable) {
                        }
                        updateAudioUi()
                    }
                }
                override fun onStartTrackingTouch(sb: SeekBar?) {}
                override fun onStopTrackingTouch(sb: SeekBar?) {}
            })
        }
        volPill.addView(shadeVolSeek)
        shadeVolPct = TextView(this).apply {
            text = "--%"
            textSize = 11.5f
            setTextColor(Color.parseColor("#CBD5E1"))
        }
        volPill.addView(shadeVolPct)
        root.addView(volPill)

        // Notifications header
        val nHdr = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(2), dp(16), dp(2), dp(8))
        }
        shadeNotifHeader = TextView(this).apply {
            text = "Notifications"
            textSize = 12.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#CBD5E1"))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        nHdr.addView(shadeNotifHeader)
        nHdr.addView(TextView(this).apply {
            text = "Clear all"
            textSize = 12f
            setTextColor(Color.parseColor("#93C5FD"))
            setPadding(dp(8), dp(2), dp(4), dp(2))
            setOnClickListener { NotificationStore.clearAll() }
        })
        root.addView(nHdr)

        val nScroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
        }
        shadeNotifList = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        nScroll.addView(shadeNotifList)
        root.addView(nScroll)

        // Bottom swipe-up close handle
        val closeHandle = FrameLayout(this).apply {
            setPadding(0, dp(8), 0, dp(4))
            setOnClickListener { setShadeVisible(false) }
        }
        closeHandle.addView(View(this).apply {
            background = pillBg("#55FFFFFF", 3)
            layoutParams = FrameLayout.LayoutParams(dp(42), dp(4), Gravity.CENTER)
        })
        root.addView(closeHandle)

        return root
    }

    // ── Real Android AppWidgetHost Management ────────────────────────────────

    private fun loadSavedWidgetsOrDefaults() {
        val saved = prefs.getString("widget_ids_csv", null)
        if (saved != null) {
            widgetIds = saved.split(",")
                .mapNotNull { it.trim().toIntOrNull() }
                .filter { appWidgetManager.getAppWidgetInfo(it) != null }
                .toMutableList()
            rebuildWidgetsView()
            return
        }

        // First launch: automatically bind the phone's real Weather/Clock widget if permission granted via ADB!
        val installed = appWidgetManager.installedProviders
        val preferredClasses = listOf(
            "com.coloros.widget.smallweather.RealmeWeather",
            "com.coloros.widget.smallweather.OppoWeatherSingle",
            "com.coloros.alarmclock.widget.DigitalAppWidgetProvider",
            "com.google.android.apps.gsa.staticplugins.smartspace.widget.SmartspaceWidgetProvider",
        )
        for (cls in preferredClasses) {
            val provider = installed.firstOrNull { it.provider.className == cls } ?: continue
            val id = appWidgetHost.allocateAppWidgetId()
            val bound = try {
                appWidgetManager.bindAppWidgetIdIfAllowed(id, provider.provider)
            } catch (_: Throwable) {
                false
            }
            if (bound) {
                widgetIds.add(id)
                break
            } else {
                appWidgetHost.deleteAppWidgetId(id)
            }
        }
        saveWidgetIds()
        rebuildWidgetsView()
    }

    private fun saveWidgetIds() {
        prefs.edit().putString("widget_ids_csv", widgetIds.joinToString(",")).apply()
    }

    private fun rebuildWidgetsView() {
        widgetsSlot.removeAllViews()
        var validCount = 0
        val dead = mutableListOf<Int>()
        for (id in widgetIds) {
            val info = appWidgetManager.getAppWidgetInfo(id)
            if (info == null) {
                dead.add(id)
                continue
            }
            try {
                val hostView: AppWidgetHostView = appWidgetHost.createView(applicationContext, id, info)
                hostView.setAppWidget(id, info)
                val targetH = info.minHeight.coerceIn(dp(84), dp(220))
                val wrap = FrameLayout(this).apply {
                    layoutParams = LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        targetH,
                    ).apply { bottomMargin = dp(10) }
                    setOnLongClickListener {
                        confirmRemoveWidget(id, info.loadLabel(packageManager))
                        true
                    }
                }
                wrap.addView(
                    hostView,
                    FrameLayout.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                    ),
                )
                widgetsSlot.addView(wrap)
                validCount++
            } catch (_: Throwable) {
                dead.add(id)
            }
        }
        if (dead.isNotEmpty()) {
            widgetIds.removeAll(dead)
            saveWidgetIds()
        }
        fallbackClockContainer.visibility = if (validCount == 0) View.VISIBLE else View.GONE
    }

    private fun showHomeMenuDialog() {
        val options = arrayOf("Add Android Widget", "Open All Apps", "Open Control Center", "Wallpaper Style")
        AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
            .setTitle("Home Screen")
            .setItems(options) { _, which ->
                when (which) {
                    0 -> showWidgetPickerDialog()
                    1 -> setDrawerVisible(true)
                    2 -> setShadeVisible(true)
                    3 -> cycleWallpaperStyle()
                }
            }
            .show()
    }

    private fun showWidgetPickerDialog() {
        val providers = appWidgetManager.installedProviders
            .sortedBy { it.loadLabel(packageManager).lowercase(Locale.ROOT) }
        if (providers.isEmpty()) {
            Toast.makeText(this, "No widgets available", Toast.LENGTH_SHORT).show()
            return
        }
        val labels = providers.map { p ->
            val appName = try {
                val ai = packageManager.getApplicationInfo(p.provider.packageName, 0)
                packageManager.getApplicationLabel(ai).toString()
            } catch (_: Throwable) {
                p.provider.packageName.substringAfterLast('.')
            }
            val wLabel = p.loadLabel(packageManager).ifBlank { p.provider.shortClassName }
            "$appName — $wLabel"
        }.toTypedArray()

        AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
            .setTitle("Add Widget to Home")
            .setItems(labels) { _, which ->
                bindAndAddWidget(providers[which])
            }
            .show()
    }

    private fun bindAndAddWidget(info: AppWidgetProviderInfo) {
        val id = appWidgetHost.allocateAppWidgetId()
        val allowed = try {
            appWidgetManager.bindAppWidgetIdIfAllowed(id, info.provider)
        } catch (_: Throwable) {
            false
        }
        if (allowed) {
            completeWidgetAdd(id)
        } else {
            val intent = Intent(AppWidgetManager.ACTION_APPWIDGET_BIND).apply {
                putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id)
                putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER, info.provider)
            }
            try {
                startActivityForResult(intent, REQ_BIND_WIDGET)
            } catch (_: Throwable) {
                appWidgetHost.deleteAppWidgetId(id)
                Toast.makeText(this, "Could not bind widget", Toast.LENGTH_SHORT).show()
            }
        }
    }

    private fun completeWidgetAdd(id: Int) {
        val info = appWidgetManager.getAppWidgetInfo(id)
        if (info != null && info.configure != null) {
            pendingConfigWidgetId = id
            val intent = Intent(AppWidgetManager.ACTION_APPWIDGET_CONFIGURE).apply {
                component = info.configure
                putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id)
            }
            try {
                startActivityForResult(intent, REQ_CONFIG_WIDGET)
                return
            } catch (_: Throwable) {
                pendingConfigWidgetId = AppWidgetManager.INVALID_APPWIDGET_ID
            }
        }
        if (!widgetIds.contains(id)) {
            widgetIds.add(id)
            saveWidgetIds()
        }
        rebuildWidgetsView()
    }

    private fun confirmRemoveWidget(id: Int, name: String) {
        AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
            .setTitle(name)
            .setItems(arrayOf("Remove Widget", "Add Another Widget")) { _, which ->
                if (which == 0) {
                    widgetIds.remove(id)
                    appWidgetHost.deleteAppWidgetId(id)
                    saveWidgetIds()
                    rebuildWidgetsView()
                } else {
                    showWidgetPickerDialog()
                }
            }
            .show()
    }

    // ── Wallpaper ────────────────────────────────────────────────────────────

    private fun loadWallpaper() {
        val style = prefs.getInt("wallpaper_style", 0)
        if (style == 0) {
            try {
                val wm = WallpaperManager.getInstance(this)
                val dr = wm.drawable
                if (dr != null) {
                    wallpaperImage.setImageDrawable(dr)
                    wallpaperImage.visibility = View.VISIBLE
                    return
                }
            } catch (_: Throwable) {
                // Android 13+ may restrict wallpaper read without storage permission; use clean aurora
            }
        }
        wallpaperImage.visibility = View.GONE
        val palettes = arrayOf(
            intArrayOf(Color.parseColor("#0D152E"), Color.parseColor("#182B59"), Color.parseColor("#0B1120")),
            intArrayOf(Color.parseColor("#1A102E"), Color.parseColor("#2E1A52"), Color.parseColor("#0D0A1A")),
            intArrayOf(Color.parseColor("#071D26"), Color.parseColor("#0E3B4A"), Color.parseColor("#071018")),
            intArrayOf(Color.parseColor("#121212"), Color.parseColor("#1E1E24"), Color.parseColor("#0A0A0D")),
        )
        val colors = palettes[style % palettes.size]
        rootFrame.background = GradientDrawable(GradientDrawable.Orientation.TL_BR, colors)
    }

    private fun cycleWallpaperStyle() {
        val next = (prefs.getInt("wallpaper_style", 0) + 1) % 4
        prefs.edit().putInt("wallpaper_style", next).apply()
        loadWallpaper()
    }

    // ── Apps, Home Icons & Dock ──────────────────────────────────────────────

    private fun loadAppsAsync() {
        Thread {
            val pm = packageManager
            val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            val resolved = pm.queryIntentActivities(intent, PackageManager.MATCH_ALL)
            val seen = HashSet<String>()
            val list = ArrayList<AppEntry>()
            for (ri in resolved) {
                val pkg = ri.activityInfo?.packageName ?: continue
                if (pkg == packageName) continue
                if (!seen.add(pkg)) continue
                val lbl = try {
                    ri.loadLabel(pm).toString().trim()
                } catch (_: Throwable) {
                    pkg
                }
                val icon = try {
                    ri.loadIcon(pm)
                } catch (_: Throwable) {
                    pm.defaultActivityIcon
                }
                list.add(AppEntry(pkg, if (lbl.isEmpty()) pkg else lbl, icon))
            }
            list.sortBy { it.label.lowercase(Locale.ROOT) }
            mainHandler.post {
                allApps = list
                loadHomeAndDockLayout()
                rebuildHomeAndDock()
                applyDrawerFilter()
            }
        }.start()
    }

    private fun loadHomeAndDockLayout() {
        val installed = allApps.map { it.packageName }.toHashSet()
        val savedDock = prefs.getString("dock_csv", null)
        val savedHome = prefs.getString("home_csv", null)

        if (savedDock != null && savedHome != null) {
            dockPackages = savedDock.split(",").map { it.trim() }.filter { installed.contains(it) }.toMutableList()
            homePackages = savedHome.split(",").map { it.trim() }.filter { installed.contains(it) }.toMutableList()
            if (dockPackages.isNotEmpty() || homePackages.isNotEmpty()) return
        }

        val preferredDock = listOf(
            "com.google.android.dialer",
            "com.google.android.apps.messaging",
            "com.android.chrome",
            "com.whatsapp",
            "com.oplus.camera",
            "com.android.camera",
        )
        dockPackages = preferredDock.filter { installed.contains(it) }.take(5).toMutableList()

        val preferredHome = listOf(
            "com.google.android.youtube",
            "com.instagram.android",
            "com.instagram.lite",
            "com.spotify.music",
            "com.google.android.apps.youtube.music",
            "com.android.vending",
            "com.oneplus.gallery",
            "com.coloros.gallery3d",
            "com.google.android.apps.photos",
            "com.android.settings",
            "com.reddit.frontpage",
            "com.google.android.gm",
        )
        homePackages = preferredHome
            .filter { installed.contains(it) && !dockPackages.contains(it) }
            .take(8)
            .toMutableList()

        for (app in allApps) {
            if (dockPackages.size < 5 && !dockPackages.contains(app.packageName) && !homePackages.contains(app.packageName)) {
                dockPackages.add(app.packageName)
            } else if (homePackages.size < 8 && !dockPackages.contains(app.packageName) && !homePackages.contains(app.packageName)) {
                homePackages.add(app.packageName)
            }
            if (dockPackages.size >= 5 && homePackages.size >= 8) break
        }
        saveHomeAndDock()
    }

    private fun saveHomeAndDock() {
        prefs.edit()
            .putString("dock_csv", dockPackages.joinToString(","))
            .putString("home_csv", homePackages.joinToString(","))
            .apply()
    }

    private fun rebuildHomeAndDock() {
        val byPkg = allApps.associateBy { it.packageName }

        // Clean borderless Home Icons (4 columns, directly over wallpaper)
        homeIconsGrid.removeAllViews()
        val homeApps = homePackages.mapNotNull { byPkg[it] }.take(12)
        for ((idx, rowApps) in homeApps.chunked(4).withIndex()) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                if (idx > 0) setPadding(0, dp(12), 0, 0)
            }
            for (app in rowApps) {
                row.addView(buildCleanAppIcon(app, showLabel = true, iconDp = 50, onHome = true))
            }
            repeat(4 - rowApps.size) {
                row.addView(View(this).apply {
                    layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
                })
            }
            homeIconsGrid.addView(row)
        }

        // Clean borderless floating Bottom Dock (5 icons)
        dockRow.removeAllViews()
        for (app in dockPackages.mapNotNull { byPkg[it] }.take(5)) {
            dockRow.addView(buildCleanAppIcon(app, showLabel = false, iconDp = 48, onHome = true))
        }
    }

    private fun buildCleanAppIcon(app: AppEntry, showLabel: Boolean, iconDp: Int, onHome: Boolean): View {
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(4), dp(2), dp(4), dp(2))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            setOnClickListener { launchAppOnCurrentDisplay(app.packageName) }
            setOnLongClickListener {
                if (onHome) showHomeIconMenu(app) else showAppActionMenu(app)
                true
            }
        }
        col.addView(ImageView(this).apply {
            setImageDrawable(app.icon)
            scaleType = ImageView.ScaleType.FIT_CENTER
            layoutParams = LinearLayout.LayoutParams(dp(iconDp), dp(iconDp))
        })
        if (showLabel) {
            col.addView(TextView(this).apply {
                text = app.label
                textSize = 11.5f
                setTextColor(Color.WHITE)
                setShadowLayer(4f, 0f, 1.5f, Color.parseColor("#99000000"))
                gravity = Gravity.CENTER
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(2), dp(5), dp(2), 0)
            })
        }
        return col
    }

    private fun showHomeIconMenu(app: AppEntry) {
        val inDock = dockPackages.contains(app.packageName)
        val items = arrayOf(
            if (inDock) "Remove from Dock" else "Remove from Home",
            "Add Android Widget",
        )
        AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
            .setTitle(app.label)
            .setItems(items) { _, which ->
                if (which == 0) {
                    if (inDock) dockPackages.remove(app.packageName) else homePackages.remove(app.packageName)
                    saveHomeAndDock()
                    rebuildHomeAndDock()
                } else {
                    showWidgetPickerDialog()
                }
            }
            .show()
    }

    private fun showAppActionMenu(app: AppEntry) {
        val onHome = homePackages.contains(app.packageName)
        val inDock = dockPackages.contains(app.packageName)
        val items = arrayOf(
            if (onHome) "Remove from Home screen" else "Add to Home screen",
            if (inDock) "Remove from Dock" else "Add to Dock",
        )
        AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
            .setTitle(app.label)
            .setItems(items) { _, which ->
                if (which == 0) {
                    if (onHome) homePackages.remove(app.packageName) else homePackages.add(app.packageName)
                } else {
                    if (inDock) {
                        dockPackages.remove(app.packageName)
                    } else {
                        if (dockPackages.size >= 5) dockPackages.removeAt(dockPackages.lastIndex)
                        dockPackages.add(0, app.packageName)
                    }
                }
                saveHomeAndDock()
                rebuildHomeAndDock()
            }
            .show()
    }

    private fun applyDrawerFilter() {
        val q = drawerQuery.lowercase(Locale.ROOT)
        filteredApps = if (q.isEmpty()) {
            allApps
        } else {
            allApps.filter {
                it.label.lowercase(Locale.ROOT).contains(q) ||
                    it.packageName.lowercase(Locale.ROOT).contains(q)
            }
        }
        drawerAdapter.notifyDataSetChanged()
    }

    private fun setDrawerVisible(visible: Boolean) {
        drawerOverlay.visibility = if (visible) View.VISIBLE else View.GONE
        if (visible) {
            shadeOverlay.visibility = View.GONE
            applyDrawerFilter()
        } else {
            drawerSearch.setText("")
        }
    }

    private fun setShadeVisible(visible: Boolean) {
        shadeOverlay.visibility = if (visible) View.VISIBLE else View.GONE
        if (visible) {
            drawerOverlay.visibility = View.GONE
            updateAudioUi()
            NotificationStore.refreshNow()
            refreshNotificationsUi()
        }
    }

    // ── Live Status, Audio & Notification Updates ────────────────────────────

    private fun refreshNotificationsUi() {
        val items = NotificationStore.items
        statusNotifDot.visibility = if (items.isNotEmpty()) View.VISIBLE else View.GONE
        shadeNotifHeader.text = if (items.isEmpty()) "Notifications" else "Notifications (${items.size})"

        shadeNotifList.removeAllViews()
        if (items.isEmpty()) {
            shadeNotifList.addView(TextView(this).apply {
                text = "No notifications"
                textSize = 13f
                gravity = Gravity.CENTER
                setTextColor(Color.parseColor("#6B7794"))
                setPadding(0, dp(28), 0, dp(28))
            })
            return
        }
        for (n in items) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(12), dp(10), dp(10), dp(10))
                background = pillBg("#1AFFFFFF", 16)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(8) }
                setOnClickListener {
                    setShadeVisible(false)
                    launchAppOnCurrentDisplay(n.packageName)
                }
            }
            val icon = try {
                packageManager.getApplicationIcon(n.packageName)
            } catch (_: Throwable) {
                packageManager.defaultActivityIcon
            }
            row.addView(ImageView(this).apply {
                setImageDrawable(icon)
                layoutParams = LinearLayout.LayoutParams(dp(30), dp(30)).apply {
                    marginEnd = dp(10)
                }
            })
            val col = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            }
            col.addView(TextView(this).apply {
                text = "${n.appName} · ${formatAge(n.postTime)}"
                textSize = 10.5f
                setTextColor(Color.parseColor("#93C5FD"))
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
            })
            col.addView(TextView(this).apply {
                text = n.title
                textSize = 13f
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                setTextColor(Color.WHITE)
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
            })
            if (n.text.isNotEmpty()) {
                col.addView(TextView(this).apply {
                    text = n.text
                    textSize = 11.5f
                    setTextColor(Color.parseColor("#D1D5DB"))
                    maxLines = 2
                    ellipsize = TextUtils.TruncateAt.END
                })
            }
            row.addView(col)
            if (n.clearable) {
                row.addView(TextView(this).apply {
                    text = "✕"
                    textSize = 12f
                    gravity = Gravity.CENTER
                    setTextColor(Color.parseColor("#9CA3AF"))
                    layoutParams = LinearLayout.LayoutParams(dp(28), dp(28))
                    setOnClickListener { NotificationStore.dismiss(n.key) }
                })
            }
            shadeNotifList.addView(row)
        }
    }

    private fun updateBatteryUi(intentArg: Intent?) {
        val intent = intentArg ?: try {
            registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        } catch (_: Throwable) {
            null
        } ?: return
        val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
        val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
        val pct = if (level >= 0) ((level * 100f) / scale).roundToInt().coerceIn(0, 100) else 0
        val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
            status == BatteryManager.BATTERY_STATUS_FULL
        val txt = if (charging) "⚡$pct%" else "$pct%"
        statusBattText.text = txt
        shadeBattText.text = txt
    }

    private fun updateNetworkUi() {
        try {
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            val caps = cm.getNetworkCapabilities(cm.activeNetwork)
            statusNetText.text = when {
                caps == null -> "Offline"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "Wi-Fi"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "5G"
                else -> ""
            }
        } catch (_: Throwable) {
        }
    }

    private fun updateAudioUi() {
        val max = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
        val cur = audioManager.getStreamVolume(AudioManager.STREAM_MUSIC)
        val pct = ((cur * 100f) / max).roundToInt()
        shadeVolSeek.max = max
        shadeVolSeek.progress = cur
        shadeVolPct.text = "$pct%"
        shadeMuteCircle.background = circleBg(if (cur == 0) "#26FFFFFF" else "#2563EB")
        shadeMuteCircle.text = if (cur == 0) "🔇" else "🔊"
        shadeMuteLabel.text = if (cur == 0) "Muted" else "Sound"

        val mode = audioManager.ringerMode
        shadeRingerCircle.background = circleBg(
            if (mode == AudioManager.RINGER_MODE_NORMAL) "#2563EB" else "#26FFFFFF"
        )
        shadeRingerLabel.text = when (mode) {
            AudioManager.RINGER_MODE_SILENT -> "Silent"
            AudioManager.RINGER_MODE_VIBRATE -> "Vibrate"
            else -> "Ring"
        }
    }

    private fun toggleMediaMute() {
        try {
            audioManager.adjustStreamVolume(AudioManager.STREAM_MUSIC, AudioManager.ADJUST_TOGGLE_MUTE, 0)
        } catch (_: Throwable) {
        }
        updateAudioUi()
    }

    private fun cycleRingerMode() {
        val next = when (audioManager.ringerMode) {
            AudioManager.RINGER_MODE_NORMAL -> AudioManager.RINGER_MODE_VIBRATE
            AudioManager.RINGER_MODE_VIBRATE -> AudioManager.RINGER_MODE_SILENT
            else -> AudioManager.RINGER_MODE_NORMAL
        }
        try {
            audioManager.ringerMode = next
        } catch (_: Throwable) {
        }
        updateAudioUi()
    }

    private fun sendMediaKey(keyCode: Int) {
        val now = SystemClock.uptimeMillis()
        try {
            audioManager.dispatchMediaKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0))
            audioManager.dispatchMediaKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, keyCode, 0))
        } catch (_: Throwable) {
        }
    }

    private fun launchAppOnCurrentDisplay(pkg: String) {
        val launchIntent = packageManager.getLaunchIntentForPackage(pkg) ?: return
        launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        setDrawerVisible(false)
        try {
            val dispId = display?.displayId ?: 0
            if (dispId > 0) {
                val opts = ActivityOptions.makeBasic().setLaunchDisplayId(dispId)
                startActivity(launchIntent, opts.toBundle())
            } else {
                startActivity(launchIntent)
            }
        } catch (_: Throwable) {
            try {
                startActivity(launchIntent)
            } catch (_: Throwable) {
            }
        }
    }

    private fun launchSettingsAction(action: String) {
        val intent = Intent(action).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        try {
            val dispId = display?.displayId ?: 0
            if (dispId > 0) {
                val opts = ActivityOptions.makeBasic().setLaunchDisplayId(dispId)
                startActivity(intent, opts.toBundle())
            } else {
                startActivity(intent)
            }
        } catch (_: Throwable) {
            try {
                startActivity(intent)
            } catch (_: Throwable) {
            }
        }
    }

    // ── Drawer Grid Adapter & Visual Primitives ──────────────────────────────

    private inner class DrawerGridAdapter : BaseAdapter() {
        override fun getCount(): Int = filteredApps.size
        override fun getItem(position: Int): Any = filteredApps[position]
        override fun getItemId(position: Int): Long = position.toLong()
        override fun getView(position: Int, convertView: View?, parent: ViewGroup?): View {
            val app = filteredApps[position]
            val cell = LinearLayout(this@HomeActivity).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER_HORIZONTAL
                setPadding(dp(4), dp(4), dp(4), dp(4))
            }
            cell.addView(ImageView(this@HomeActivity).apply {
                setImageDrawable(app.icon)
                scaleType = ImageView.ScaleType.FIT_CENTER
                layoutParams = LinearLayout.LayoutParams(dp(48), dp(48))
            })
            cell.addView(TextView(this@HomeActivity).apply {
                text = app.label
                textSize = 11.5f
                setTextColor(Color.parseColor("#F1F5F9"))
                gravity = Gravity.CENTER
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(2), dp(5), dp(2), 0)
            })
            return cell
        }
    }

    private fun circleQuickTile(
        icon: String,
        label: String,
        active: Boolean,
        onClick: () -> Unit,
    ): Triple<LinearLayout, TextView, TextView> {
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            setOnClickListener { onClick() }
        }
        val circle = TextView(this).apply {
            text = icon
            textSize = 18f
            gravity = Gravity.CENTER
            setTextColor(Color.WHITE)
            background = circleBg(if (active) "#2563EB" else "#26FFFFFF")
            layoutParams = LinearLayout.LayoutParams(dp(50), dp(50))
        }
        val lbl = TextView(this).apply {
            text = label
            textSize = 11f
            setTextColor(Color.parseColor("#D1D5DB"))
            gravity = Gravity.CENTER
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, dp(5), 0, 0)
        }
        col.addView(circle)
        col.addView(lbl)
        return Triple(col, circle, lbl)
    }

    private fun circleBg(fillHex: String): GradientDrawable {
        return GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(Color.parseColor(fillHex))
        }
    }

    private fun pillBg(fillHex: String, radiusDp: Int): GradientDrawable {
        return GradientDrawable().apply {
            setColor(Color.parseColor(fillHex))
            cornerRadius = dp(radiusDp).toFloat()
        }
    }

    private fun formatAge(postTimeMs: Long): String {
        val diffSec = ((System.currentTimeMillis() - postTimeMs) / 1000L).coerceAtLeast(0L)
        return when {
            diffSec < 60 -> "now"
            diffSec < 3600 -> "${diffSec / 60}m"
            diffSec < 86400 -> "${diffSec / 3600}h"
            else -> "${diffSec / 86400}d"
        }
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).roundToInt()
}
