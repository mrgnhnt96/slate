package dev.slate.slate_flutter

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import io.flutter.embedding.engine.plugins.FlutterPlugin
import io.flutter.embedding.engine.plugins.activity.ActivityAware
import io.flutter.embedding.engine.plugins.activity.ActivityPluginBinding

/** The launch intent's string extra that carries the token. */
private const val TOKEN_EXTRA = "SLATE_TOKEN"

/**
 * Tells the Dart server which app it's in, for `GET /info` and the socket's name, and the token
 * the computer launched it with.
 */
class SlateFlutterPlugin :
    FlutterPlugin,
    ActivityAware,
    SlateHostApi {
    private var context: Context? = null

    /** Whether the launch intent has been read; it's read once, from the first activity. */
    private var read = false
    private var token: String? = null

    /** `launchToken` calls that came before any activity attached. */
    private val waiting = mutableListOf<(Result<String?>) -> Unit>()

    override fun onAttachedToEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        context = binding.applicationContext
        SlateHostApi.setUp(binding.binaryMessenger, this)
    }

    override fun onDetachedFromEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        SlateHostApi.setUp(binding.binaryMessenger, null)
        context = null
        answer(null)
    }

    /**
     * Reads the token from the intent that launched the first activity, and takes it out of
     * the intent so the app's own code never sees it. Intents that come later, through
     * `onNewIntent` or another activity, never change it.
     */
    override fun onAttachedToActivity(binding: ActivityPluginBinding) {
        if (read) return
        val intent = binding.activity.intent
        val launched = intent?.getStringExtra(TOKEN_EXTRA)
        intent?.removeExtra(TOKEN_EXTRA)
        answer(launched)
    }

    override fun onDetachedFromActivityForConfigChanges() {}

    override fun onReattachedToActivityForConfigChanges(binding: ActivityPluginBinding) {}

    override fun onDetachedFromActivity() {}

    override fun launchToken(callback: (Result<String?>) -> Unit) {
        if (read) callback(Result.success(token)) else waiting.add(callback)
    }

    /** Settles the token, once, and answers everyone waiting for it. */
    private fun answer(launched: String?) {
        if (!read) {
            read = true
            token = launched
        }
        waiting.forEach { it(Result.success(token)) }
        waiting.clear()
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
