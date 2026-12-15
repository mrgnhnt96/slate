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

  /// The Flutter view's top left in its window, which fills the screen, in
  /// pixels.
  func viewOrigin() throws -> ViewOrigin? {
    let windows = UIApplication.shared.connectedScenes
      .compactMap { $0 as? UIWindowScene }
      .flatMap { $0.windows }
    guard let window = windows.first(where: { $0.isKeyWindow }) ?? windows.first,
      let view = flutterView(in: window.rootViewController)
    else { return nil }
    let origin = view.convert(CGPoint.zero, to: nil)
    let scale = window.screen.scale
    return ViewOrigin(x: Double(origin.x * scale), y: Double(origin.y * scale))
  }

  private func flutterView(in controller: UIViewController?) -> UIView? {
    guard let controller else { return nil }
    if let flutter = controller as? FlutterViewController { return flutter.view }
    for child in controller.children {
      if let view = flutterView(in: child) { return view }
    }
    return flutterView(in: controller.presentedViewController)
  }
}
