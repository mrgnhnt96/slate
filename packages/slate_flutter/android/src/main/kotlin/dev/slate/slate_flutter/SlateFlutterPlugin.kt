package dev.slate.slate_flutter

import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.system.ErrnoException
import android.system.Os
import android.view.View
import android.view.ViewGroup
import io.flutter.embedding.android.FlutterView
import io.flutter.embedding.engine.plugins.FlutterPlugin
import io.flutter.embedding.engine.plugins.activity.ActivityAware
import io.flutter.embedding.engine.plugins.activity.ActivityPluginBinding
import java.util.TimeZone

/** The launch intent's string extra that carries the token. */
private const val TOKEN_EXTRA = "SLATE_TOKEN"

/** The launch intent's string extras that carry the look, as docs/time-and-look.md names them. */
private val LOOK_EXTRAS =
    listOf("SLATE_TIME", "SLATE_ZONE", "SLATE_APPEARANCE", "SLATE_ACCENT", "SLATE_TEXT_SIZE", "SLATE_LOCALE")

/**
 * Tells the Dart server which app it's in, for `GET /info` and the socket's name, and the token
 * and look the computer launched it with.
 */
class SlateFlutterPlugin :
    FlutterPlugin,
    ActivityAware,
    SlateHostApi {
    private var context: Context? = null

    /** The activity the app shows, for where its Flutter view is on the screen. */
    private var activity: Activity? = null

    /** The binding the permission listener is added to, while there's an activity. */
    private var binding: ActivityPluginBinding? = null

    private val access = Permissions { context }

    /** Whether the launch intent has been read; it's read once, from the first activity. */
    private var read = false
    private var token: String? = null

    /** The look extras the launch intent had, by name. */
    private var look: Map<String, String> = emptyMap()

    /** The look as Dart gets it, made once: making it sets the process's time zone. */
    private val settings: LaunchSettings by lazy {
        val zone = look["SLATE_ZONE"]
        LaunchSettings(
            time = look["SLATE_TIME"],
            zone = zone,
            appearance = look["SLATE_APPEARANCE"],
            accent = look["SLATE_ACCENT"],
            textSize = look["SLATE_TEXT_SIZE"],
            locale = look["SLATE_LOCALE"],
            zoneSet = zone != null && setZone(zone),
        )
    }

    /** `launchToken` and `launchSettings` calls that came before any activity attached. */
    private val waiting = mutableListOf<() -> Unit>()

    override fun onAttachedToEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        context = binding.applicationContext
        SlateHostApi.setUp(binding.binaryMessenger, this)
    }

    override fun onDetachedFromEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        SlateHostApi.setUp(binding.binaryMessenger, null)
        context = null
        access.cancel()
        answer(null, emptyMap())
    }

    /**
     * Reads the token and look from the intent that launched the first activity, and takes them
     * out of the intent so the app's own code never sees them. Intents that come later, through
     * `onNewIntent` or another activity, never change them.
     */
    override fun onAttachedToActivity(binding: ActivityPluginBinding) {
        attach(binding)
        if (read) return
        val intent = binding.activity.intent
        val launched = intent?.getStringExtra(TOKEN_EXTRA)
        intent?.removeExtra(TOKEN_EXTRA)
        val extras = mutableMapOf<String, String>()
        for (name in LOOK_EXTRAS) {
            intent?.getStringExtra(name)?.let { extras[name] = it }
            intent?.removeExtra(name)
        }
        answer(launched, extras)
    }

    /** A request asked before a config change is answered to the activity that comes after it. */
    override fun onDetachedFromActivityForConfigChanges() {
        detach()
    }

    override fun onReattachedToActivityForConfigChanges(binding: ActivityPluginBinding) {
        attach(binding)
    }

    override fun onDetachedFromActivity() {
        detach()
        access.cancel()
    }

    private fun attach(binding: ActivityPluginBinding) {
        activity = binding.activity
        access.activity = binding.activity
        binding.addRequestPermissionsResultListener(access)
        this.binding = binding
    }

    private fun detach() {
        binding?.removeRequestPermissionsResultListener(access)
        binding = null
        activity = null
        access.activity = null
    }

    override fun permissions(names: List<String>, callback: (Result<List<PermissionReading>>) -> Unit) {
        callback(runCatching { names.map(access::read) })
    }

    override fun requestPermission(name: String, provisional: Boolean, callback: (Result<PermissionReading>) -> Unit) {
        try {
            access.request(name, callback)
        } catch (error: FlutterError) {
            callback(Result.failure(error))
        }
    }

    /** The FlutterView's top left on the screen, in pixels. */
    override fun viewOrigin(): ViewOrigin? {
        val root = activity?.window?.decorView ?: return null
        val view = flutterView(root) ?: return null
        val place = IntArray(2)
        view.getLocationOnScreen(place)
        return ViewOrigin(x = place[0].toDouble(), y = place[1].toDouble())
    }

    private fun flutterView(view: View): View? {
        if (view is FlutterView) return view
        if (view is ViewGroup) {
            for (index in 0 until view.childCount) {
                flutterView(view.getChildAt(index))?.let { return it }
            }
        }
        return null
    }

    override fun launchToken(callback: (Result<String?>) -> Unit) {
        whenRead { callback(Result.success(token)) }
    }

    override fun launchSettings(callback: (Result<LaunchSettings>) -> Unit) {
        whenRead { callback(runCatching { settings }) }
    }

    /** Runs [then] once the launch intent has been read: now, or when the first activity attaches. */
    private fun whenRead(then: () -> Unit) {
        if (read) then() else waiting.add(then)
    }

    /** Settles the token and look, once, and answers everyone waiting for them. */
    private fun answer(launched: String?, extras: Map<String, String>) {
        if (!read) {
            read = true
            token = launched
            look = extras
        }
        waiting.forEach { it() }
        waiting.clear()
    }

    /**
     * Makes [name] the process's time zone: `TZ`, which bionic's `localtime_r`, and so Dart's
     * local time, reads afresh on each call, and Java's default zone. False when the device's
     * time zone database doesn't know it or `TZ` can't be set.
     */
    private fun setZone(name: String): Boolean {
        if (name !in TimeZone.getAvailableIDs()) return false
        try {
            Os.setenv("TZ", name, true)
        } catch (error: ErrnoException) {
            return false
        }
        TimeZone.setDefault(TimeZone.getTimeZone(name))
        return true
    }

    /** Android serves on a Unix socket named for the package, so no port is ever asked for. */
    override fun launchPort(): String? = null

    override fun appInfo(): AppInfo {
        val context = context ?: throw FlutterError("detached", "The plugin isn't attached to an engine", null)
        val packages = context.packageManager
        val info =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                packages.getPackageInfo(context.packageName, PackageManager.PackageInfoFlags.of(0))
            } else {
                @Suppress("DEPRECATION")
                packages.getPackageInfo(context.packageName, 0)
            }
        val build =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                info.longVersionCode
            } else {
                @Suppress("DEPRECATION")
                info.versionCode.toLong()
            }
        return AppInfo(
            id = context.packageName,
            name = context.applicationInfo.loadLabel(packages).toString(),
            version = info.versionName ?: "",
            build = build.toString(),
        )
    }
}
