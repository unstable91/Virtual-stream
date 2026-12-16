package com.unstablevs.companion

import android.app.Activity
import android.app.ActivityManager
import android.app.ActivityOptions
import android.content.BroadcastReceiver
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
 * Native Android Virtual Phone Home Screen, Interactive Widgets, Full App Drawer,
 * and Swipe-Down Control Center & Notification Shade running directly inside the
 * UnstableVS virtual display at 60 FPS while the physical phone stays off and locked.
 */
class HomeActivity : Activity() {

    private data class AppEntry(
        val packageName: String,
        val label: String,
        val icon: Drawable,
    )

    private lateinit var prefs: SharedPreferences
    private lateinit var audioManager: AudioManager
    private val mainHandler = Handler(Looper.getMainLooper())

    private var allApps: List<AppEntry> = emptyList()
    private var filteredApps: List<AppEntry> = emptyList()
    private var pinnedPackages: MutableList<String> = mutableListOf()
    private var drawerFilterPinnedOnly = false
    private var drawerQuery = ""

    // Root overlays
    private lateinit var rootFrame: FrameLayout
    private lateinit var homeScroll: ScrollView
    private lateinit var drawerOverlay: LinearLayout
    private lateinit var shadeOverlay: LinearLayout

    // Status bar widgets
    private lateinit var statusNotifPill: TextView
    private lateinit var statusNetView: TextView
    private lateinit var statusBattView: TextView

    // Home widgets
    private lateinit var heroSubText: TextView
    private lateinit var battPctText: TextView
    private lateinit var battDetailText: TextView
    private lateinit var battBarFill: View
    private lateinit var ramText: TextView
    private lateinit var volWidgetText: TextView
    private lateinit var homeNotifContainer: LinearLayout
    private lateinit var favGridContainer: LinearLayout
    private lateinit var dockContainer: LinearLayout

    // App drawer views
    private lateinit var searchInput: EditText
    private lateinit var drawerAllTab: TextView
    private lateinit var drawerPinnedTab: TextView
    private lateinit var drawerCountText: TextView
    private lateinit var drawerGrid: GridView
    private lateinit var drawerAdapter: AppGridAdapter

    // Shade / Control Center views
    private lateinit var shadeVolSeek: SeekBar
    private lateinit var shadeVolLabel: TextView
    private lateinit var shadeMuteTileSub: TextView
    private lateinit var shadeRingerTileSub: TextView
    private lateinit var shadeNotifTitle: TextView
    private lateinit var shadeNotifList: LinearLayout

    // Swipe gesture tracking on home screen
    private var touchStartY = 0f
    private var touchStartX = 0f

    private val notifListener: () -> Unit = {
        refreshNotificationsUi()
    }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            updateBatteryAndSystem(intent)
        }
    }

    private val periodicRefresh = object : Runnable {
        override fun run() {
            updateBatteryAndSystem(null)
            updateAudioUi()
            updateNetworkUi()
            mainHandler.postDelayed(this, 5000)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS)
        prefs = getSharedPreferences("uvs_home_prefs", Context.MODE_PRIVATE)
        audioManager = getSystemService(Context.AUDIO_SERVICE) as AudioManager

        buildUi()
        loadAppsAsync()
        NotificationStore.addListener(notifListener)
        NotificationStore.refreshNow()
        refreshNotificationsUi()
    }

    override fun onResume() {
        super.onResume()
        try {
            registerReceiver(batteryReceiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        } catch (_: Throwable) {
        }
        updateBatteryAndSystem(null)
        updateAudioUi()
        updateNetworkUi()
        NotificationStore.refreshNow()
        refreshNotificationsUi()
        mainHandler.removeCallbacks(periodicRefresh)
        mainHandler.postDelayed(periodicRefresh, 4000)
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
                // Stay on Virtual Phone Home instead of exiting to AOSP SecondaryDisplayLauncher
            }
        }
    }

    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        if (drawerOverlay.visibility != View.VISIBLE && shadeOverlay.visibility != View.VISIBLE) {
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    touchStartX = ev.rawX
                    touchStartY = ev.rawY
                }
                MotionEvent.ACTION_UP -> {
                    val dy = ev.rawY - touchStartY
                    val dx = ev.rawX - touchStartX
                    if (abs(dy) > dp(72) && abs(dy) > abs(dx) * 1.4f) {
                        if (dy > 0 && touchStartY < dp(180)) {
                            setShadeVisible(true)
                            return true
                        } else if (dy < 0 && !homeScroll.canScrollVertically(1)) {
                            setDrawerVisible(true)
                            return true
                        }
                    }
                }
            }
        }
        return super.dispatchTouchEvent(ev)
    }

    // ── UI Construction ──────────────────────────────────────────────────────

    private fun buildUi() {
        rootFrame = FrameLayout(this).apply {
            background = GradientDrawable(
                GradientDrawable.Orientation.TL_BR,
                intArrayOf(
                    Color.parseColor("#0B1124"),
                    Color.parseColor("#111B38"),
                    Color.parseColor("#090D1A"),
                ),
            )
        }

        val mainColumn = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        mainColumn.addView(buildStatusBar())

        homeScroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f,
            )
        }
        homeScroll.addView(buildHomeContent())
        mainColumn.addView(homeScroll)
        mainColumn.addView(buildBottomDock())

        rootFrame.addView(mainColumn)

        drawerOverlay = buildAppDrawerOverlay()
        drawerOverlay.visibility = View.GONE
        rootFrame.addView(drawerOverlay)

        shadeOverlay = buildControlCenterShadeOverlay()
        shadeOverlay.visibility = View.GONE
        rootFrame.addView(shadeOverlay)

        setContentView(rootFrame)
    }

    private fun buildStatusBar(): View {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
            setOnClickListener { setShadeVisible(true) }
        }

        val clock = TextClock(this).apply {
            format12Hour = "h:mm"
            format24Hour = "HH:mm"
            textSize = 13f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#F3F6FF"))
        }
        bar.addView(clock)

        statusNotifPill = TextView(this).apply {
            text = ""
            textSize = 10.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#DBEAFE"))
            background = pillBg("#2563EB", 10)
            setPadding(dp(7), dp(2), dp(7), dp(2))
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginStart = dp(8) }
        }
        bar.addView(statusNotifPill)

        // Center pull-down pill indicator
        val spacerL = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
        }
        bar.addView(spacerL)

        val handle = View(this).apply {
            background = pillBg("#4B5B84", 3)
            layoutParams = LinearLayout.LayoutParams(dp(34), dp(4))
        }
        bar.addView(handle)

        val spacerR = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
        }
        bar.addView(spacerR)

        statusNetView = TextView(this).apply {
            text = "5G"
            textSize = 11f
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            setTextColor(Color.parseColor("#A5B4D4"))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(8) }
        }
        bar.addView(statusNetView)

        statusBattView = TextView(this).apply {
            text = "--%"
            textSize = 11f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#86EFAC"))
            background = cardBg("#1A243D", "#2E3F66", 9)
            setPadding(dp(7), dp(2), dp(7), dp(2))
        }
        bar.addView(statusBattView)

        return bar
    }

    private fun buildHomeContent(): View {
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(8), dp(16), dp(12))
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }

        // 1. Hero Clock & Date Widget (realme UI / Pixel style)
        val heroCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(14), dp(16), dp(14))
            background = GradientDrawable(
                GradientDrawable.Orientation.TL_BR,
                intArrayOf(
                    Color.parseColor("#232F54"),
                    Color.parseColor("#18213D"),
                ),
            ).apply {
                cornerRadius = dp(20).toFloat()
                setStroke(dp(1), Color.parseColor("#334470"))
            }
            setOnClickListener { setShadeVisible(true) }
        }

        val heroTopRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        val bigClock = TextClock(this).apply {
            format12Hour = "h:mm"
            format24Hour = "HH:mm"
            textSize = 42f
            typeface = Typeface.create("sans-serif-light", Typeface.BOLD)
            setTextColor(Color.WHITE)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        heroTopRow.addView(bigClock)

        val controlChip = TextView(this).apply {
            text = "Controls ⌄"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#BFDBFE"))
            background = cardBg("#253663", "#3B5998", 12)
            setPadding(dp(10), dp(6), dp(10), dp(6))
            setOnClickListener { setShadeVisible(true) }
        }
        heroTopRow.addView(controlChip)
        heroCard.addView(heroTopRow)

        val dateClock = TextClock(this).apply {
            format12Hour = "EEEE, MMM d"
            format24Hour = "EEEE, MMM d"
            textSize = 14f
            typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
            setTextColor(Color.parseColor("#C7D6F5"))
        }
        heroCard.addView(dateClock)

        heroSubText = TextView(this).apply {
            text = "UnstableVS Virtual Phone · Tap status bar for Control Center"
            textSize = 11.5f
            setTextColor(Color.parseColor("#8CA0CA"))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, dp(4), 0, 0)
        }
        heroCard.addView(heroSubText)

        col.addView(heroCard)
        col.addView(vSpace(12))

        // 2. Dual Interactive Widgets Row (Battery/Device + Media/Volume)
        val widgetsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
        }

        // Left Widget: Battery & RAM
        val battCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(12), dp(11), dp(12), dp(11))
            background = cardBg("#161E35", "#273558", 18)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        battCard.addView(label("BATTERY", 10f, "#7C93C4", true))
        battPctText = TextView(this).apply {
            text = "--%"
            textSize = 24f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#F8FAFC"))
            setPadding(0, dp(2), 0, dp(4))
        }
        battCard.addView(battPctText)

        val barTrack = FrameLayout(this).apply {
            background = pillBg("#25304D", 4)
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(6))
        }
        battBarFill = View(this).apply {
            background = pillBg("#22C55E", 4)
            layoutParams = FrameLayout.LayoutParams(dp(40), ViewGroup.LayoutParams.MATCH_PARENT)
        }
        barTrack.addView(battBarFill)
        battCard.addView(barTrack)

        battDetailText = TextView(this).apply {
            text = "Checking..."
            textSize = 11f
            setTextColor(Color.parseColor("#94A3B8"))
            setPadding(0, dp(6), 0, 0)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        battCard.addView(battDetailText)

        ramText = TextView(this).apply {
            text = "RAM --"
            textSize = 10.5f
            setTextColor(Color.parseColor("#64748B"))
            setPadding(0, dp(2), 0, 0)
        }
        battCard.addView(ramText)
        widgetsRow.addView(battCard)

        // Right Widget: Media & Volume Controls
        val mediaCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(12), dp(11), dp(12), dp(11))
            background = cardBg("#161E35", "#273558", 18)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f).apply {
                marginStart = dp(6)
            }
        }
        mediaCard.addView(label("MEDIA & AUDIO", 10f, "#7C93C4", true))

        val mediaBtns = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            setPadding(0, dp(8), 0, dp(8))
        }
        mediaBtns.addView(miniBtn("⏮") { sendMediaKey(KeyEvent.KEYCODE_MEDIA_PREVIOUS) })
        mediaBtns.addView(hSpace(6))
        mediaBtns.addView(miniBtn("⏯", accent = true) { sendMediaKey(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE) })
        mediaBtns.addView(hSpace(6))
        mediaBtns.addView(miniBtn("⏭") { sendMediaKey(KeyEvent.KEYCODE_MEDIA_NEXT) })
        mediaCard.addView(mediaBtns)

        val volRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        volRow.addView(miniBtn("−") {
            adjustMediaVolume(-1)
        })
        volWidgetText = TextView(this).apply {
            text = "🔊 --%"
            textSize = 11.5f
            gravity = Gravity.CENTER
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#E2E8F0"))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        volRow.addView(volWidgetText)
        volRow.addView(miniBtn("+") {
            adjustMediaVolume(1)
        })
        mediaCard.addView(volRow)
        widgetsRow.addView(mediaCard)

        col.addView(widgetsRow)
        col.addView(vSpace(12))

        // 3. Live Notifications Preview Widget
        homeNotifContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(12), dp(10), dp(12), dp(10))
            background = cardBg("#161E35", "#273558", 18)
        }
        col.addView(homeNotifContainer)
        col.addView(vSpace(12))

        // 4. Favorites / Pinned Apps Grid (4x2)
        val favCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(10), dp(10), dp(10), dp(10))
            background = cardBg("#141B30", "#253152", 20)
        }
        val favHeader = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(6), 0, dp(6), dp(6))
        }
        favHeader.addView(label("FAVORITE APPS", 10f, "#7C93C4", true).apply {
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        })
        val allAppsLink = TextView(this).apply {
            text = "All Apps ›"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#60A5FA"))
            setPadding(dp(6), dp(2), dp(4), dp(2))
            setOnClickListener { setDrawerVisible(true) }
        }
        favHeader.addView(allAppsLink)
        favCard.addView(favHeader)

        favGridContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }
        favCard.addView(favGridContainer)
        col.addView(favCard)
        col.addView(vSpace(12))

        // 5. Glass Search & App Drawer Launcher Pill
        val searchPill = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(11), dp(14), dp(11))
            background = cardBg("#1B2440", "#324370", 24)
            setOnClickListener {
                setDrawerVisible(true)
                searchInput.requestFocus()
            }
        }
        searchPill.addView(TextView(this).apply {
            text = "🔍  Search all phone apps..."
            textSize = 13f
            setTextColor(Color.parseColor("#94A3B8"))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        })
        searchPill.addView(TextView(this).apply {
            text = "Apps ↑"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#93C5FD"))
            background = pillBg("#253663", 10)
            setPadding(dp(9), dp(4), dp(9), dp(4))
        })
        col.addView(searchPill)

        return col
    }

    private fun buildBottomDock(): View {
        val wrapper = FrameLayout(this).apply {
            setPadding(dp(14), dp(4), dp(14), dp(12))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        dockContainer = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            setPadding(dp(10), dp(8), dp(10), dp(8))
            background = cardBg("#1B2440", "#334470", 24)
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        wrapper.addView(dockContainer)
        return wrapper
    }

    // ── Full App Drawer Overlay ──────────────────────────────────────────────

    private fun buildAppDrawerOverlay(): LinearLayout {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F50C1222"))
            setPadding(dp(14), dp(12), dp(14), dp(10))
            isClickable = true
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        // Top handle + header
        val topRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(4), dp(4), dp(4), dp(10))
        }
        val titleCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        titleCol.addView(label("All Apps", 18f, "#F8FAFC", true))
        drawerCountText = label("Long-press any app to pin to Home", 11f, "#94A3B8", false)
        titleCol.addView(drawerCountText)
        topRow.addView(titleCol)

        val closeBtn = TextView(this).apply {
            text = "✕"
            textSize = 15f
            gravity = Gravity.CENTER
            setTextColor(Color.parseColor("#CBD5E1"))
            background = cardBg("#1E2945", "#334470", 14)
            layoutParams = LinearLayout.LayoutParams(dp(34), dp(34))
            setOnClickListener { setDrawerVisible(false) }
        }
        topRow.addView(closeBtn)
        root.addView(topRow)

        // Search box
        searchInput = EditText(this).apply {
            hint = "Search apps..."
            setHintTextColor(Color.parseColor("#64748B"))
            setTextColor(Color.WHITE)
            textSize = 14f
            isSingleLine = true
            background = cardBg("#172038", "#31426E", 14)
            setPadding(dp(14), dp(10), dp(14), dp(10))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                    drawerQuery = s?.toString()?.trim().orEmpty()
                    applyDrawerFilter()
                }
                override fun afterTextChanged(s: Editable?) {}
            })
        }
        root.addView(searchInput)
        root.addView(vSpace(8))

        // Filter tabs (All / Pinned)
        val filterRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 0, 0, dp(8))
        }
        drawerAllTab = TextView(this).apply {
            text = "All Apps"
            textSize = 12f
            gravity = Gravity.CENTER
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setPadding(dp(14), dp(6), dp(14), dp(6))
            setOnClickListener {
                drawerFilterPinnedOnly = false
                updateDrawerTabStyle()
                applyDrawerFilter()
            }
        }
        drawerPinnedTab = TextView(this).apply {
            text = "★ Pinned"
            textSize = 12f
            gravity = Gravity.CENTER
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setPadding(dp(14), dp(6), dp(14), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginStart = dp(8) }
            setOnClickListener {
                drawerFilterPinnedOnly = true
                updateDrawerTabStyle()
                applyDrawerFilter()
            }
        }
        filterRow.addView(drawerAllTab)
        filterRow.addView(drawerPinnedTab)
        updateDrawerTabStyle()
        root.addView(filterRow)

        drawerAdapter = AppGridAdapter()
        drawerGrid = GridView(this).apply {
            numColumns = 4
            verticalSpacing = dp(10)
            horizontalSpacing = dp(6)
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
                filteredApps.getOrNull(position)?.let { togglePin(it) }
                true
            }
        }
        root.addView(drawerGrid)

        return root
    }

    // ── Swipe-Down Control Center & Notification Shade Overlay ───────────────

    private fun buildControlCenterShadeOverlay(): LinearLayout {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#F50A0F1D"))
            setPadding(dp(16), dp(12), dp(16), dp(12))
            isClickable = true
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        // Header
        val hdr = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(2), 0, dp(10))
        }
        val shadeClock = TextClock(this).apply {
            format12Hour = "h:mm · EEE, MMM d"
            format24Hour = "HH:mm · EEE, MMM d"
            textSize = 15f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.WHITE)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        hdr.addView(shadeClock)

        val closeShade = TextView(this).apply {
            text = "Close ⌃"
            textSize = 12f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#CBD5E1"))
            background = cardBg("#1E2945", "#334470", 12)
            setPadding(dp(10), dp(6), dp(10), dp(6))
            setOnClickListener { setShadeVisible(false) }
        }
        hdr.addView(closeShade)
        root.addView(hdr)

        // Control Center Tiles (2 rows x 3 cols)
        val row1 = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        val (muteTile, muteSub) = controlTile("🔊", "Media Mute", "Active") {
            toggleMediaMute()
        }
        shadeMuteTileSub = muteSub
        val (ringerTile, ringerSub) = controlTile("🔔", "Ringer", "Normal") {
            cycleRingerMode()
        }
        shadeRingerTileSub = ringerSub
        val (playTile, _) = controlTile("⏯", "Play / Pause", "Media") {
            sendMediaKey(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE)
        }
        row1.addView(muteTile)
        row1.addView(hSpace(8))
        row1.addView(ringerTile)
        row1.addView(hSpace(8))
        row1.addView(playTile)
        root.addView(row1)
        root.addView(vSpace(8))

        val row2 = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        val (nextTile, _) = controlTile("⏭", "Next Track", "Skip") {
            sendMediaKey(KeyEvent.KEYCODE_MEDIA_NEXT)
        }
        val (wifiTile, _) = controlTile("📶", "Network", "Wi-Fi / 5G") {
            setShadeVisible(false)
            launchSettingsAction(Settings.ACTION_WIFI_SETTINGS)
        }
        val (settingsTile, _) = controlTile("⚙", "Phone Settings", "Open") {
            setShadeVisible(false)
            launchSettingsAction(Settings.ACTION_SETTINGS)
        }
        row2.addView(nextTile)
        row2.addView(hSpace(8))
        row2.addView(wifiTile)
        row2.addView(hSpace(8))
        row2.addView(settingsTile)
        root.addView(row2)
        root.addView(vSpace(10))

        // Media Volume Slider Card
        val volCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(12), dp(10), dp(12), dp(8))
            background = cardBg("#161E35", "#273558", 16)
        }
        val volHdr = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        volHdr.addView(label("Media Volume", 12f, "#E2E8F0", true).apply {
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        })
        shadeVolLabel = label("--%", 12f, "#93C5FD", true)
        volHdr.addView(shadeVolLabel)
        volCard.addView(volHdr)

        shadeVolSeek = SeekBar(this).apply {
            max = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
            progress = audioManager.getStreamVolume(AudioManager.STREAM_MUSIC)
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
        volCard.addView(shadeVolSeek)
        root.addView(volCard)
        root.addView(vSpace(12))

        // Notifications Header + Clear All
        val nHdr = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(2), 0, dp(2), dp(8))
        }
        shadeNotifTitle = label("Notifications", 13f, "#E2E8F0", true).apply {
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        nHdr.addView(shadeNotifTitle)
        val clearBtn = TextView(this).apply {
            text = "Clear All"
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#93C5FD"))
            background = cardBg("#1E2945", "#334470", 10)
            setPadding(dp(10), dp(4), dp(10), dp(4))
            setOnClickListener { NotificationStore.clearAll() }
        }
        nHdr.addView(clearBtn)
        root.addView(nHdr)

        val notifScroll = ScrollView(this).apply {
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
        notifScroll.addView(shadeNotifList)
        root.addView(notifScroll)

        return root
    }

    // ── Data & Refresh Logic ─────────────────────────────────────────────────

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
                loadPinnedDefaultsIfNeeded()
                rebuildHomeFavoritesAndDock()
                applyDrawerFilter()
            }
        }.start()
    }

    private fun loadPinnedDefaultsIfNeeded() {
        val saved = prefs.getString("pinned_csv", null)
        val installedSet = allApps.map { it.packageName }.toHashSet()
        if (!saved.isNullOrBlank()) {
            pinnedPackages = saved.split(",")
                .map { it.trim() }
                .filter { it.isNotEmpty() && installedSet.contains(it) }
                .toMutableList()
            if (pinnedPackages.isNotEmpty()) return
        }

        // Smart default pinned apps tailored to popular installed apps on the phone
        val preferred = listOf(
            "com.google.android.youtube",
            "com.instagram.android",
            "com.instagram.lite",
            "com.whatsapp",
            "com.android.chrome",
            "com.google.android.apps.messaging",
            "com.google.android.dialer",
            "com.android.settings",
            "com.oneplus.gallery",
            "com.coloros.gallery3d",
            "com.google.android.apps.photos",
            "com.android.vending",
            "com.spotify.music",
            "com.reddit.frontpage",
        )
        pinnedPackages = preferred.filter { installedSet.contains(it) }.take(13).toMutableList()
        if (pinnedPackages.size < 8) {
            for (app in allApps) {
                if (!pinnedPackages.contains(app.packageName)) {
                    pinnedPackages.add(app.packageName)
                }
                if (pinnedPackages.size >= 13) break
            }
        }
        savePinned()
    }

    private fun savePinned() {
        prefs.edit().putString("pinned_csv", pinnedPackages.joinToString(",")).apply()
    }

    private fun togglePin(app: AppEntry) {
        if (pinnedPackages.contains(app.packageName)) {
            pinnedPackages.remove(app.packageName)
            Toast.makeText(this, "Unpinned ${app.label}", Toast.LENGTH_SHORT).show()
        } else {
            pinnedPackages.add(0, app.packageName)
            Toast.makeText(this, "Pinned ${app.label} to Home", Toast.LENGTH_SHORT).show()
        }
        savePinned()
        rebuildHomeFavoritesAndDock()
        applyDrawerFilter()
    }

    private fun rebuildHomeFavoritesAndDock() {
        val byPkg = allApps.associateBy { it.packageName }
        val pinnedApps = pinnedPackages.mapNotNull { byPkg[it] }

        // Bottom Dock: first 5 pinned apps
        val dockApps = pinnedApps.take(5)
        dockContainer.removeAllViews()
        for (app in dockApps) {
            dockContainer.addView(buildIconTile(app, showLabel = false, iconDp = 42).apply {
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            })
        }

        // Favorites Grid (up to 8 apps = 2 rows x 4 cols)
        val gridApps = if (pinnedApps.size > 5) {
            pinnedApps.drop(5).take(8)
        } else {
            allApps.filter { a -> dockApps.none { it.packageName == a.packageName } }.take(8)
        }
        favGridContainer.removeAllViews()
        val chunks = gridApps.chunked(4)
        for ((rowIdx, rowApps) in chunks.withIndex()) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                if (rowIdx > 0) setPadding(0, dp(8), 0, 0)
            }
            for (app in rowApps) {
                row.addView(buildIconTile(app, showLabel = true, iconDp = 44).apply {
                    layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
                })
            }
            // Pad incomplete row so icons align cleanly
            repeat(4 - rowApps.size) {
                row.addView(View(this).apply {
                    layoutParams = LinearLayout.LayoutParams(0, 1, 1f)
                })
            }
            favGridContainer.addView(row)
        }
    }

    private fun buildIconTile(app: AppEntry, showLabel: Boolean, iconDp: Int): View {
        val tile = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(4), dp(4), dp(4), dp(4))
            setOnClickListener { launchAppOnCurrentDisplay(app.packageName) }
            setOnLongClickListener {
                togglePin(app)
                true
            }
        }
        val iv = ImageView(this).apply {
            setImageDrawable(app.icon)
            scaleType = ImageView.ScaleType.FIT_CENTER
            layoutParams = LinearLayout.LayoutParams(dp(iconDp), dp(iconDp))
        }
        tile.addView(iv)
        if (showLabel) {
            val tv = TextView(this).apply {
                text = app.label
                textSize = 11f
                setTextColor(Color.parseColor("#E2E8F0"))
                gravity = Gravity.CENTER
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(2), dp(5), dp(2), 0)
            }
            tile.addView(tv)
        }
        return tile
    }

    private fun applyDrawerFilter() {
        val q = drawerQuery.lowercase(Locale.ROOT)
        val pinSet = pinnedPackages.toHashSet()
        filteredApps = allApps.filter { app ->
            val okPin = !drawerFilterPinnedOnly || pinSet.contains(app.packageName)
            val okQuery = q.isEmpty() ||
                app.label.lowercase(Locale.ROOT).contains(q) ||
                app.packageName.lowercase(Locale.ROOT).contains(q)
            okPin && okQuery
        }
        drawerCountText.text = "${filteredApps.size} apps · Long-press any app to pin to Home"
        drawerAdapter.notifyDataSetChanged()
    }

    private fun updateDrawerTabStyle() {
        fun style(tv: TextView, active: Boolean) {
            tv.background = if (active) pillBg("#2563EB", 12) else cardBg("#182038", "#2B395E", 12)
            tv.setTextColor(if (active) Color.WHITE else Color.parseColor("#94A3B8"))
        }
        style(drawerAllTab, !drawerFilterPinnedOnly)
        style(drawerPinnedTab, drawerFilterPinnedOnly)
    }

    private fun setDrawerVisible(visible: Boolean) {
        drawerOverlay.visibility = if (visible) View.VISIBLE else View.GONE
        if (visible) {
            shadeOverlay.visibility = View.GONE
            applyDrawerFilter()
        } else {
            searchInput.setText("")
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

    private fun refreshNotificationsUi() {
        val items = NotificationStore.items
        val count = items.size

        if (count > 0) {
            statusNotifPill.text = "🔔 $count"
            statusNotifPill.visibility = View.VISIBLE
        } else {
            statusNotifPill.visibility = View.GONE
        }

        // Extract live weather text if any weather app notification exists
        val weatherItem = items.firstOrNull {
            it.packageName.contains("weather", ignoreCase = true) ||
                it.title.contains("°", ignoreCase = true) ||
                it.text.contains("°", ignoreCase = true)
        }
        if (weatherItem != null) {
            heroSubText.text = "☀ ${weatherItem.title} ${weatherItem.text}".trim()
        }

        // Update Home preview widget (top 2 notifications)
        homeNotifContainer.removeAllViews()
        val hdr = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(2), 0, dp(2), dp(6))
            setOnClickListener { setShadeVisible(true) }
        }
        hdr.addView(label("NOTIFICATIONS (${count})", 10f, "#7C93C4", true).apply {
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        })
        hdr.addView(label("Shade ⌄", 11f, "#60A5FA", true))
        homeNotifContainer.addView(hdr)

        if (items.isEmpty()) {
            val emptyMsg = if (NotificationStore.serviceRef == null) {
                "Waiting for notification bridge · Tap Controls ⌄ for Quick Settings"
            } else {
                "All caught up · Swipe down for Control Center"
            }
            homeNotifContainer.addView(TextView(this).apply {
                text = emptyMsg
                textSize = 12f
                setTextColor(Color.parseColor("#94A3B8"))
                setPadding(dp(2), dp(2), dp(2), dp(2))
                setOnClickListener { setShadeVisible(true) }
            })
        } else {
            for (n in items.take(2)) {
                homeNotifContainer.addView(buildNotificationRow(n, compact = true))
            }
        }

        // Update full Control Center Shade notifications list
        shadeNotifTitle.text = "Notifications ($count)"
        shadeNotifList.removeAllViews()
        if (items.isEmpty()) {
            shadeNotifList.addView(TextView(this).apply {
                text = "No active notifications"
                textSize = 13f
                gravity = Gravity.CENTER
                setTextColor(Color.parseColor("#64748B"))
                setPadding(dp(12), dp(28), dp(12), dp(28))
            })
        } else {
            for (n in items) {
                shadeNotifList.addView(buildNotificationRow(n, compact = false))
            }
        }
    }

    private fun buildNotificationRow(n: LiveNotif, compact: Boolean): View {
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(10), dp(8), dp(8), dp(8))
            background = cardBg(
                if (compact) "#1B2542" else "#161E35",
                if (compact) "#2D3C66" else "#273558",
                14,
            )
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(6) }
            setOnClickListener {
                setShadeVisible(false)
                launchAppOnCurrentDisplay(n.packageName)
            }
        }

        val appIcon = try {
            packageManager.getApplicationIcon(n.packageName)
        } catch (_: Throwable) {
            packageManager.defaultActivityIcon
        }
        val iv = ImageView(this).apply {
            setImageDrawable(appIcon)
            layoutParams = LinearLayout.LayoutParams(dp(30), dp(30)).apply {
                marginEnd = dp(10)
            }
        }
        row.addView(iv)

        val textCol = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        }
        textCol.addView(TextView(this).apply {
            text = "${n.appName} · ${formatAge(n.postTime)}"
            textSize = 10.5f
            setTextColor(Color.parseColor("#93C5FD"))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        })
        textCol.addView(TextView(this).apply {
            text = n.title
            textSize = 12.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.WHITE)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        })
        if (n.text.isNotEmpty()) {
            textCol.addView(TextView(this).apply {
                text = n.text
                textSize = 11.5f
                setTextColor(Color.parseColor("#CBD5E1"))
                maxLines = if (compact) 1 else 2
                ellipsize = TextUtils.TruncateAt.END
            })
        }
        row.addView(textCol)

        if (!compact && n.clearable) {
            val dismiss = TextView(this).apply {
                text = "✕"
                textSize = 12f
                gravity = Gravity.CENTER
                setTextColor(Color.parseColor("#94A3B8"))
                layoutParams = LinearLayout.LayoutParams(dp(28), dp(28))
                setOnClickListener { NotificationStore.dismiss(n.key) }
            }
            row.addView(dismiss)
        }
        return row
    }

    private fun updateBatteryAndSystem(intentArg: Intent?) {
        val intent = intentArg ?: try {
            registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        } catch (_: Throwable) {
            null
        }
        if (intent != null) {
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            val tempTenths = intent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0)
            val pct = if (level >= 0) ((level * 100f) / scale).roundToInt().coerceIn(0, 100) else 0
            val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                status == BatteryManager.BATTERY_STATUS_FULL
            val bolt = if (charging) "⚡ " else ""
            statusBattView.text = "$bolt$pct%"
            statusBattView.setTextColor(
                when {
                    charging -> Color.parseColor("#86EFAC")
                    pct <= 20 -> Color.parseColor("#FCA5A5")
                    else -> Color.parseColor("#E2E8F0")
                }
            )
            battPctText.text = "$bolt$pct%"
            val tempC = tempTenths / 10.0
            battDetailText.text = if (charging) {
                String.format(Locale.US, "Charging · %.1f°C", tempC)
            } else {
                String.format(Locale.US, "On battery · %.1f°C", tempC)
            }
            val barColor = when {
                charging -> "#22C55E"
                pct <= 20 -> "#EF4444"
                pct <= 45 -> "#F59E0B"
                else -> "#3B82F6"
            }
            battBarFill.background = pillBg(barColor, 4)
            battBarFill.post {
                val parentW = (battBarFill.parent as? View)?.width ?: 0
                if (parentW > 0) {
                    val lp = battBarFill.layoutParams
                    lp.width = ((parentW * pct) / 100).coerceAtLeast(dp(6))
                    battBarFill.layoutParams = lp
                }
            }
        }

        // Live RAM telemetry
        try {
            val am = getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
            val mi = ActivityManager.MemoryInfo()
            am.getMemoryInfo(mi)
            val availGb = mi.availMem.toDouble() / (1024.0 * 1024.0 * 1024.0)
            val totalGb = mi.totalMem.toDouble() / (1024.0 * 1024.0 * 1024.0)
            ramText.text = String.format(Locale.US, "RAM %.1f / %.1f GB free", availGb, totalGb)
        } catch (_: Throwable) {
        }
    }

    private fun updateNetworkUi() {
        try {
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            val caps = cm.getNetworkCapabilities(cm.activeNetwork)
            statusNetView.text = when {
                caps == null -> "Offline"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "Wi-Fi"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "5G"
                else -> "Online"
            }
        } catch (_: Throwable) {
        }
    }

    private fun updateAudioUi() {
        val max = audioManager.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
        val cur = audioManager.getStreamVolume(AudioManager.STREAM_MUSIC)
        val pct = ((cur * 100f) / max).roundToInt()
        volWidgetText.text = if (cur == 0) "🔇 Mute" else "🔊 $pct%"
        shadeVolSeek.max = max
        shadeVolSeek.progress = cur
        shadeVolLabel.text = "$pct%"
        shadeMuteTileSub.text = if (cur == 0) "Muted" else "$pct%"
        shadeRingerTileSub.text = when (audioManager.ringerMode) {
            AudioManager.RINGER_MODE_SILENT -> "Silent"
            AudioManager.RINGER_MODE_VIBRATE -> "Vibrate"
            else -> "Ring"
        }
    }

    private fun adjustMediaVolume(delta: Int) {
        val dir = if (delta > 0) AudioManager.ADJUST_RAISE else AudioManager.ADJUST_LOWER
        try {
            audioManager.adjustStreamVolume(AudioManager.STREAM_MUSIC, dir, 0)
        } catch (_: Throwable) {
        }
        updateAudioUi()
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
            Toast.makeText(this, "Use Desktop Panel for DND/Silent", Toast.LENGTH_SHORT).show()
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

    // ── Grid Adapter & Small UI Helpers ──────────────────────────────────────

    private inner class AppGridAdapter : BaseAdapter() {
        override fun getCount(): Int = filteredApps.size
        override fun getItem(position: Int): Any = filteredApps[position]
        override fun getItemId(position: Int): Long = position.toLong()
        override fun getView(position: Int, convertView: View?, parent: ViewGroup?): View {
            val app = filteredApps[position]
            val pinned = pinnedPackages.contains(app.packageName)
            val cell = LinearLayout(this@HomeActivity).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER_HORIZONTAL
                setPadding(dp(4), dp(8), dp(4), dp(8))
                background = cardBg(
                    if (pinned) "#1B2848" else "#141C32",
                    if (pinned) "#365496" else "#222E4D",
                    14,
                )
            }
            val iv = ImageView(this@HomeActivity).apply {
                setImageDrawable(app.icon)
                scaleType = ImageView.ScaleType.FIT_CENTER
                layoutParams = LinearLayout.LayoutParams(dp(46), dp(46))
            }
            cell.addView(iv)
            cell.addView(TextView(this@HomeActivity).apply {
                text = if (pinned) "★ ${app.label}" else app.label
                textSize = 11f
                setTextColor(Color.parseColor("#E2E8F0"))
                gravity = Gravity.CENTER
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(3), dp(6), dp(3), 0)
            })
            return cell
        }
    }

    private fun controlTile(
        icon: String,
        title: String,
        subtitle: String,
        onClick: () -> Unit,
    ): Pair<LinearLayout, TextView> {
        val tile = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(11), dp(10), dp(11), dp(10))
            background = cardBg("#1A2440", "#2E3F66", 16)
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
            setOnClickListener { onClick() }
        }
        tile.addView(TextView(this).apply {
            text = icon
            textSize = 17f
            setTextColor(Color.WHITE)
        })
        tile.addView(TextView(this).apply {
            text = title
            textSize = 11.5f
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.parseColor("#F1F5F9"))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            setPadding(0, dp(4), 0, 0)
        })
        val sub = TextView(this).apply {
            text = subtitle
            textSize = 10.5f
            setTextColor(Color.parseColor("#93C5FD"))
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        tile.addView(sub)
        return tile to sub
    }

    private fun miniBtn(text: String, accent: Boolean = false, onClick: () -> Unit): TextView {
        return TextView(this).apply {
            this.text = text
            textSize = 13f
            gravity = Gravity.CENTER
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setTextColor(Color.WHITE)
            background = if (accent) pillBg("#2563EB", 11) else cardBg("#222F52", "#344675", 11)
            layoutParams = LinearLayout.LayoutParams(dp(32), dp(30))
            setOnClickListener { onClick() }
        }
    }

    private fun label(text: String, sp: Float, colorHex: String, bold: Boolean): TextView {
        return TextView(this).apply {
            this.text = text
            textSize = sp
            setTextColor(Color.parseColor(colorHex))
            typeface = Typeface.create("sans-serif-medium", if (bold) Typeface.BOLD else Typeface.NORMAL)
        }
    }

    private fun cardBg(fillHex: String, strokeHex: String, radiusDp: Int): GradientDrawable {
        return GradientDrawable().apply {
            setColor(Color.parseColor(fillHex))
            setStroke(dp(1), Color.parseColor(strokeHex))
            cornerRadius = dp(radiusDp).toFloat()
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

    private fun vSpace(d: Int) = View(this).apply {
        layoutParams = LinearLayout.LayoutParams(1, dp(d))
    }

    private fun hSpace(d: Int) = View(this).apply {
        layoutParams = LinearLayout.LayoutParams(dp(d), 1)
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).roundToInt()
}
