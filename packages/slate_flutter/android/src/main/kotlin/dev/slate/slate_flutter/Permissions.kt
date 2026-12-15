package dev.slate.slate_flutter

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import io.flutter.plugin.common.PluginRegistry

/** The permissions Slate knows, in the order their request codes go. */
private val NAMES = listOf("camera", "microphone", "photos", "location", "notifications", "contacts", "calendar", "bluetooth")

/** The first request code the plugin's requests carry: one per name after it. */
private const val FIRST_REQUEST = 0x5A70

/**
 * The runtime permissions Android asks for [name] on API level [sdk], the first being the one
 * read, or null when that level has no prompt for it and the app has it from install. Location
 * asks fine and coarse together, since Android 12 ignores a request for fine alone.
 */
internal fun androidPermissions(name: String, sdk: Int = Build.VERSION.SDK_INT): List<String>? =
    when (name) {
        "camera" -> listOf(Manifest.permission.CAMERA)
        "microphone" -> listOf(Manifest.permission.RECORD_AUDIO)
        "photos" ->
            listOf(if (sdk >= 33) Manifest.permission.READ_MEDIA_IMAGES else Manifest.permission.READ_EXTERNAL_STORAGE)
        "location" -> listOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION)
        "notifications" -> if (sdk >= 33) listOf(Manifest.permission.POST_NOTIFICATIONS) else null
        "contacts" -> listOf(Manifest.permission.READ_CONTACTS)
        "calendar" -> listOf(Manifest.permission.READ_CALENDAR)
        "bluetooth" -> if (sdk >= 31) listOf(Manifest.permission.BLUETOOTH_CONNECT) else null
        else -> throw FlutterError("failed", "no permission is $name", null)
    }

/**
 * Whether [requested], the permissions the app's merged manifest asks for, has [key], the
 * permission [androidPermissions] reads first. No key, below the API level a permission starts
 * at, is nothing to declare.
 */
internal fun declares(requested: Collection<String>, key: String?): Boolean = key == null || key in requested

/** Why a request for [name] is refused when the app doesn't declare [key]: what the developer adds. */
internal fun undeclared(name: String, key: String): String =
    "the app doesn't declare $name; add <uses-permission android:name=\"$key\" /> to AndroidManifest.xml"

/**
 * Reads the app's permissions and makes its own requests for them, through the activity. The
 * plugin's manifest declares none of them, so adding it adds no permission to the app: a
 * permission the app's own manifest doesn't ask for is read as undeclared and never requested.
 */
internal class Permissions(private val context: () -> Context?) : PluginRegistry.RequestPermissionsResultListener {
    /** The activity requests go through, and that says whether to show a rationale. */
    var activity: Activity? = null

    /** Requests the user hasn't answered yet, by permission name. */
    private val waiting = mutableMapOf<String, MutableList<(Result<PermissionReading>) -> Unit>>()

    /** The permissions the app's merged manifest asks for, read once: they don't change while it runs. */
    private var requested: Set<String>? = null

    fun read(name: String): PermissionReading {
        val permission =
            androidPermissions(name)?.first() ?: return PermissionReading(name, 1L, exists = false, declared = true)
        val context = activity ?: context() ?: throw FlutterError("detached", "The plugin isn't attached to an engine", null)
        val granted = context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
        return PermissionReading(
            name = name,
            status = if (granted) 1L else 0L,
            exists = true,
            declared = declares(requested(context), permission),
            key = permission,
            rationale = activity?.shouldShowRequestPermissionRationale(permission),
        )
    }

    private fun requested(context: Context): Set<String> =
        requested ?: run {
            val packages = context.packageManager
            val info =
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    packages.getPackageInfo(
                        context.packageName,
                        PackageManager.PackageInfoFlags.of(PackageManager.GET_PERMISSIONS.toLong()),
                    )
                } else {
                    @Suppress("DEPRECATION")
                    packages.getPackageInfo(context.packageName, PackageManager.GET_PERMISSIONS)
                }
            (info.requestedPermissions?.toSet() ?: emptySet()).also { requested = it }
        }

    /**
     * Asks for [name] the way the app would, and answers once the user has. A permission already
     * granted, or one this API level has no prompt for, answers at once. One the app's manifest
     * doesn't ask for is refused without asking Android.
     */
    fun request(name: String, callback: (Result<PermissionReading>) -> Unit) {
        val permissions = androidPermissions(name)
        val now = read(name)
        val key = now.key
        if (!now.declared && key != null) {
            callback(Result.failure(FlutterError("failed", undeclared(name, key), null)))
            return
        }
        if (permissions == null || now.status == 1L) {
            callback(Result.success(now))
            return
        }
        val activity =
            activity ?: run {
                callback(Result.failure(FlutterError("failed", "the app has no activity to ask for $name from", null)))
                return
            }
        val asking = waiting.getOrPut(name) { mutableListOf() }
        asking.add(callback)
        if (asking.size == 1) activity.requestPermissions(permissions.toTypedArray(), FIRST_REQUEST + NAMES.indexOf(name))
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ): Boolean {
        val name = NAMES.getOrNull(requestCode - FIRST_REQUEST) ?: return false
        val callbacks = waiting.remove(name) ?: return false
        val reading = runCatching { read(name) }
        callbacks.forEach { it(reading) }
        return true
    }

    /** Fails every request still waiting, when the activity goes for good. */
    fun cancel() {
        val all = waiting.toMap()
        waiting.clear()
        all.forEach { (name, callbacks) ->
            val failure = Result.failure<PermissionReading>(
                FlutterError("failed", "the activity went away before $name was answered", null),
            )
            callbacks.forEach { it(failure) }
        }
    }
}
