package dev.slate.slate_flutter_example

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

/// Answers the example's "Ask permission" button: asks Android for a runtime
/// permission, so the OS shows its prompt, and says whether it was granted.
class MainActivity : FlutterActivity() {
    private var asking: MethodChannel.Result? = null

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, CHANNEL).setMethodCallHandler { call, result ->
            if (call.method != "ask") {
                result.notImplemented()
                return@setMethodCallHandler
            }
            // Notifications ask from Android 13; before it, they don't, so
            // the camera, which asks with the same Allow, stands in.
            val permission =
                if (Build.VERSION.SDK_INT >= 33) Manifest.permission.POST_NOTIFICATIONS else Manifest.permission.CAMERA
            if (checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED) {
                result.success("granted")
                return@setMethodCallHandler
            }
            asking?.success("denied")
            asking = result
            requestPermissions(arrayOf(permission), REQUEST)
        }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != REQUEST) return
        val granted = grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED
        asking?.success(if (granted) "granted" else "denied")
        asking = null
    }

    private companion object {
        const val CHANNEL = "slate_example/permission"
        const val REQUEST = 7
    }
}
