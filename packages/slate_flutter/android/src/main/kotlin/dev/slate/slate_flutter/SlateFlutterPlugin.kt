package dev.slate.slate_flutter

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import io.flutter.embedding.engine.plugins.FlutterPlugin

/** Tells the Dart server which app it's in, for `GET /info` and the socket's name. */
class SlateFlutterPlugin :
    FlutterPlugin,
    SlateHostApi {
    private var context: Context? = null

    override fun onAttachedToEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        context = binding.applicationContext
        SlateHostApi.setUp(binding.binaryMessenger, this)
    }

    override fun onDetachedFromEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        SlateHostApi.setUp(binding.binaryMessenger, null)
        context = null
    }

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
