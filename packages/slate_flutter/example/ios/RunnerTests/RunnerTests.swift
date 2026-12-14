import Flutter
import Testing
import UIKit

@testable import slate_flutter

struct RunnerTests {

  @Test func appInfoNamesTheApp() throws {
    let info = try SlateFlutterPlugin().appInfo()
    #expect(info.id == Bundle.main.bundleIdentifier)
  }

}
