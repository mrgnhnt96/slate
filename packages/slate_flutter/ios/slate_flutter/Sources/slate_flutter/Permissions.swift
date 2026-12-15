import Foundation
import UserNotifications

// Every framework here but UserNotifications is loaded when it's first
// needed and called through the Objective-C runtime, not linked. App Store
// Connect turns down a build whose code references a privacy API (the
// camera, photos, location, contacts, calendars, Bluetooth) without the
// Info.plist key for it, so linking them would make every app that adds
// slate_flutter declare permissions it may never use.

/// `AVCaptureDevice`'s class methods.
@objc private protocol CaptureDevice {
  @objc(authorizationStatusForMediaType:)
  func authorizationStatus(for mediaType: String) -> Int
  @objc(requestAccessForMediaType:completionHandler:)
  func requestAccess(for mediaType: String, completionHandler: @escaping (Bool) -> Void)
}

/// `PHPhotoLibrary`'s class methods.
@objc private protocol PhotoLibrary {
  @objc(authorizationStatusForAccessLevel:)
  func authorizationStatus(for accessLevel: Int) -> Int
  @objc(requestAuthorizationForAccessLevel:handler:)
  func requestAuthorization(for accessLevel: Int, handler: @escaping (Int) -> Void)
}

/// `CNContactStore`'s and `EKEventStore`'s class method.
@objc private protocol EntityStoreClass {
  @objc(authorizationStatusForEntityType:)
  func authorizationStatus(for entityType: Int) -> Int
}

/// A `CNContactStore`.
@objc private protocol ContactStore {
  @objc(requestAccessForEntityType:completionHandler:)
  func requestAccess(for entityType: Int, completionHandler: @escaping (Bool, Error?) -> Void)
}

/// An `EKEventStore`: full access from iOS 17, plain access before it.
@objc private protocol EventStore {
  @objc(requestFullAccessToEventsWithCompletion:)
  func requestFullAccessToEvents(completion: @escaping (Bool, Error?) -> Void)
  @objc(requestAccessToEntityType:completion:)
  func requestAccess(to entityType: Int, completion: @escaping (Bool, Error?) -> Void)
}

/// A `CLLocationManager`.
@objc private protocol LocationManager {
  var authorizationStatus: Int { get }
  func requestWhenInUseAuthorization()
}

/// `CBManager`'s class property.
@objc private protocol BluetoothManagerClass {
  var authorization: Int { get }
}

/// `AVMediaType.video` and `.audio`.
private let videoMedia = "vide"
private let audioMedia = "soun"

/// `PHAccessLevel.readWrite`.
private let readWrite = 2

/// `CNEntityType.contacts` and `EKEntityType.event`.
private let contactsEntity = 0
private let eventEntity = 0

/// What each permission reads and asks with, and the Info.plist key iOS
/// stops the app without when it asks.
enum Permissions {
  /// The status `PermissionReading` carries when the framework won't load.
  static let unloaded: Int64 = -1

  static func reading(_ name: String) -> PermissionReading {
    reading(name, status: status(name))
  }

  /// [name]'s reading with [status], and whether the app declares its key.
  static func reading(_ name: String, status: Int64) -> PermissionReading {
    let key = usageKey(name)
    return PermissionReading(name: name, status: status, exists: true, declared: declares(key), key: key)
  }

  /// Whether the app's own Info.plist, as built, has [key]. No key is
  /// nothing to declare.
  static func declares(_ key: String?) -> Bool {
    guard let key else { return true }
    return Bundle.main.object(forInfoDictionaryKey: key) != nil
  }

  /// The raw authorization status of [name], or -1 when its framework
  /// won't load. Notifications aren't read here: their settings come back
  /// later, through `read(_:completion:)`.
  static func status(_ name: String) -> Int64 {
    switch name {
    case "camera":
      return Int64(capture()?.authorizationStatus(for: videoMedia) ?? -1)
    case "microphone":
      return Int64(capture()?.authorizationStatus(for: audioMedia) ?? -1)
    case "photos":
      return Int64(photos()?.authorizationStatus(for: readWrite) ?? -1)
    case "location":
      return Int64(locationManager()?.authorizationStatus ?? -1)
    case "contacts":
      return Int64(entityClass("Contacts", "CNContactStore")?.authorizationStatus(for: contactsEntity) ?? -1)
    case "calendar":
      return Int64(entityClass("EventKit", "EKEventStore")?.authorizationStatus(for: eventEntity) ?? -1)
    case "bluetooth":
      return Int64(bluetoothClass()?.authorization ?? -1)
    default:
      return unloaded
    }
  }

  /// Reads every permission in [names], waiting on notifications' settings.
  static func read(_ names: [String], completion: @escaping ([PermissionReading]) -> Void) {
    guard names.contains("notifications") else {
      completion(names.map(reading))
      return
    }
    UNUserNotificationCenter.current().getNotificationSettings { settings in
      DispatchQueue.main.async {
        completion(
          names.map { name in
            name == "notifications"
              ? reading(name, status: Int64(settings.authorizationStatus.rawValue))
              : reading(name)
          })
      }
    }
  }

  /// The Info.plist key iOS needs before [name] may ask, or nil when it
  /// needs none.
  static func usageKey(_ name: String) -> String? {
    switch name {
    case "camera": return "NSCameraUsageDescription"
    case "microphone": return "NSMicrophoneUsageDescription"
    case "photos": return "NSPhotoLibraryUsageDescription"
    case "location": return "NSLocationWhenInUseUsageDescription"
    case "contacts": return "NSContactsUsageDescription"
    case "calendar":
      if #available(iOS 17, *) { return "NSCalendarsFullAccessUsageDescription" }
      return "NSCalendarsUsageDescription"
    case "bluetooth": return "NSBluetoothAlwaysUsageDescription"
    default: return nil
    }
  }

  /// Makes the app's own request for [name] and calls [done] on the main
  /// thread once it's answered. iOS stops an app that asks without the
  /// Info.plist key, so a permission the app doesn't declare is refused
  /// here, before iOS is asked anything.
  static func request(_ name: String, provisional: Bool, done: @escaping (Result<Void, Error>) -> Void) {
    if let key = usageKey(name), !declares(key) {
      done(.failure(PigeonError(code: "failed", message: undeclared(name, key: key), details: nil)))
      return
    }
    let answered = { DispatchQueue.main.async { done(.success(())) } }
    let unloaded = {
      done(.failure(PigeonError(code: "failed", message: "\(name)'s framework didn't load", details: nil)))
    }
    switch name {
    case "camera", "microphone":
      guard let capture = capture() else { return unloaded() }
      capture.requestAccess(for: name == "camera" ? videoMedia : audioMedia) { _ in answered() }
    case "photos":
      guard let photos = photos() else { return unloaded() }
      photos.requestAuthorization(for: readWrite) { _ in answered() }
    case "notifications":
      var options: UNAuthorizationOptions = [.alert, .badge, .sound]
      if provisional { options.insert(.provisional) }
      UNUserNotificationCenter.current().requestAuthorization(options: options) { _, _ in answered() }
    case "contacts":
      guard let store = instance("Contacts", "CNContactStore") else { return unloaded() }
      let contacts = unsafeBitCast(store, to: ContactStore.self)
      // The store has to outlive the prompt.
      contacts.requestAccess(for: contactsEntity) { _, _ in withExtendedLifetime(store) { answered() } }
    case "calendar":
      guard let store = instance("EventKit", "EKEventStore") else { return unloaded() }
      let events = unsafeBitCast(store, to: EventStore.self)
      let reply: (Bool, Error?) -> Void = { _, _ in withExtendedLifetime(store) { answered() } }
      if store.responds(to: NSSelectorFromString("requestFullAccessToEventsWithCompletion:")) {
        events.requestFullAccessToEvents(completion: reply)
      } else {
        events.requestAccess(to: eventEntity, completion: reply)
      }
    case "location":
      guard let asker = AuthorizationWatch(framework: "CoreLocation", className: "CLLocationManager") else {
        return unloaded()
      }
      // The watch's own manager is the one told of the answer: another
      // manager's status may not have caught up yet when it is.
      asker.start(
        ask: { unsafeBitCast($0, to: LocationManager.self).requestWhenInUseAuthorization() },
        answered: { unsafeBitCast($0, to: LocationManager.self).authorizationStatus != 0 },
        done: answered)
    case "bluetooth":
      // Making a central manager is what asks.
      guard bluetoothClass() != nil,
        let asker = AuthorizationWatch(framework: "CoreBluetooth", className: "CBCentralManager")
      else { return unloaded() }
      asker.start(ask: { _ in }, answered: { _ in status("bluetooth") != 0 }, done: answered)
    default:
      done(.failure(PigeonError(code: "failed", message: "no permission is \(name)", details: nil)))
    }
  }

  /// Why a request for [name] is refused when the app doesn't declare
  /// [key]: what the developer adds. Slate never adds it.
  static func undeclared(_ name: String, key: String) -> String {
    "the app doesn't declare \(name); add \(key) to its Info.plist"
  }

  // MARK: Loading

  private static var loaded: [String: Bool] = [:]

  /// Loads a system framework by name, once.
  private static func load(_ framework: String) -> Bool {
    if let done = loaded[framework] { return done }
    let handle = dlopen("/System/Library/Frameworks/\(framework).framework/\(framework)", RTLD_LAZY)
    loaded[framework] = handle != nil
    return handle != nil
  }

  private static func type(_ framework: String, _ className: String) -> AnyClass? {
    load(framework) ? NSClassFromString(className) : nil
  }

  private static func capture() -> CaptureDevice? {
    type("AVFoundation", "AVCaptureDevice").map { unsafeBitCast($0 as AnyObject, to: CaptureDevice.self) }
  }

  private static func photos() -> PhotoLibrary? {
    type("Photos", "PHPhotoLibrary").map { unsafeBitCast($0 as AnyObject, to: PhotoLibrary.self) }
  }

  private static func entityClass(_ framework: String, _ className: String) -> EntityStoreClass? {
    type(framework, className).map { unsafeBitCast($0 as AnyObject, to: EntityStoreClass.self) }
  }

  private static func bluetoothClass() -> BluetoothManagerClass? {
    type("CoreBluetooth", "CBManager").map { unsafeBitCast($0 as AnyObject, to: BluetoothManagerClass.self) }
  }

  /// A new instance of a framework's class, made with `init`.
  static func instance(_ framework: String, _ className: String) -> NSObject? {
    (type(framework, className) as? NSObject.Type)?.init()
  }

  /// A location manager to read the app's status from. Reading it doesn't
  /// ask, and one kept for reading saves making one each time.
  private static var reader: NSObject?

  private static func locationManager() -> LocationManager? {
    if reader == nil { reader = instance("CoreLocation", "CLLocationManager") }
    return reader.map { unsafeBitCast($0, to: LocationManager.self) }
  }
}

/// Holds a manager that answers through its delegate (`CLLocationManager`,
/// `CBCentralManager`) while the user answers its prompt, and calls `done`
/// once the status is no longer not determined. Each answers its delegate
/// once when it's made, and again when the status changes.
private final class AuthorizationWatch: NSObject {
  private let manager: NSObject
  private var answered: ((NSObject) -> Bool)?
  private var done: (() -> Void)?

  /// Every watch still waiting, so none goes away before it's answered.
  private static var waiting: Set<AuthorizationWatch> = []

  init?(framework: String, className: String) {
    guard let manager = Permissions.instance(framework, className) else { return nil }
    self.manager = manager
  }

  func start(ask: (NSObject) -> Void, answered: @escaping (NSObject) -> Bool, done: @escaping () -> Void) {
    self.answered = answered
    self.done = done
    Self.waiting.insert(self)
    manager.setValue(self, forKey: "delegate")
    if answered(manager) {
      finish()
      return
    }
    ask(manager)
  }

  private func check() {
    if let answered, answered(manager) { finish() }
  }

  private func finish() {
    let done = self.done
    self.done = nil
    answered = nil
    manager.setValue(nil, forKey: "delegate")
    Self.waiting.remove(self)
    done?()
  }

  /// `CLLocationManagerDelegate`, from iOS 14.
  @objc(locationManagerDidChangeAuthorization:)
  func locationManagerDidChangeAuthorization(_ manager: AnyObject) { check() }

  /// `CBCentralManagerDelegate`'s one required method.
  @objc(centralManagerDidUpdateState:)
  func centralManagerDidUpdateState(_ central: AnyObject) { check() }
}
