import Flutter
import UIKit

/// Tells the Dart server which app it's in, for `GET /info`.
public class SlateFlutterPlugin: NSObject, FlutterPlugin, SlateHostApi {
  public static func register(with registrar: FlutterPluginRegistrar) {
    SlateHostApiSetup.setUp(binaryMessenger: registrar.messenger(), api: SlateFlutterPlugin())
  }

  func appInfo() throws -> AppInfo {
    let bundle = Bundle.main
    let string = { (key: String) in bundle.object(forInfoDictionaryKey: key) as? String }
    return AppInfo(
      id: bundle.bundleIdentifier ?? "",
      name: string("CFBundleDisplayName") ?? string("CFBundleName") ?? "",
      version: string("CFBundleShortVersionString") ?? "",
      build: string("CFBundleVersion") ?? ""
    )
  }
}
