import Flutter
import UIKit

/// Tells the Dart server which app it's in, for `GET /info`, and the token
/// and port and look the computer launched it with.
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

  /// The launch environment's `SLATE_*` look values, set the same way as the
  /// token. slate launches the app with `TZ` too, so its zone is already
  /// `SLATE_ZONE`; it's set again here, for a launch that left `TZ` out.
  func launchSettings(completion: @escaping (Result<LaunchSettings, Error>) -> Void) {
    let environment = ProcessInfo.processInfo.environment
    let zone = environment["SLATE_ZONE"]
    completion(
      .success(
        LaunchSettings(
          time: environment["SLATE_TIME"],
          zone: zone,
          appearance: environment["SLATE_APPEARANCE"],
          accent: environment["SLATE_ACCENT"],
          textSize: environment["SLATE_TEXT_SIZE"],
          locale: environment["SLATE_LOCALE"],
          zoneSet: zone.map(setZone) ?? false
        )))
  }

  /// Makes [name] the process's time zone, for Dart's local time (`TZ`) and
  /// Foundation's. False when iOS doesn't know it.
  private func setZone(_ name: String) -> Bool {
    guard let zone = TimeZone(identifier: name) else { return false }
    setenv("TZ", name, 1)
    tzset()
    NSTimeZone.default = zone
    return true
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

  /// Each permission as iOS has it.
  func permissions(names: [String], completion: @escaping (Result<[PermissionReading], Error>) -> Void) {
    Permissions.read(names) { completion(.success($0)) }
  }

  /// Makes the app's own request for [name] and answers once iOS has its
  /// answer, read afresh.
  func requestPermission(
    name: String, provisional: Bool, completion: @escaping (Result<PermissionReading, Error>) -> Void
  ) {
    Permissions.request(name, provisional: provisional) { result in
      switch result {
      case .failure(let error):
        completion(.failure(error))
      case .success:
        Permissions.read([name]) { completion(.success($0[0])) }
      }
    }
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
