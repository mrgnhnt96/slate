import Flutter
import UIKit

/// Tells the Dart server which app it's in, for `GET /info`, and the token
/// and port the computer launched it with.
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

  /// The launch environment's `SLATE_TOKEN`, which only the computer sets:
  /// `devicectl device process launch -e` or `simctl launch` with
  /// `SIMCTL_CHILD_SLATE_TOKEN`.
  func launchToken(completion: @escaping (Result<String?, Error>) -> Void) {
    completion(.success(ProcessInfo.processInfo.environment["SLATE_TOKEN"]))
  }

  /// The launch environment's `SLATE_PORT`, set the same way as the token.
  /// Dart reads it from here because `Platform.environment` is empty on iOS.
  func launchPort() throws -> String? {
    ProcessInfo.processInfo.environment["SLATE_PORT"]
  }
}
