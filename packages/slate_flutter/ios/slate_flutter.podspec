#
# To learn more about a Podspec see http://guides.cocoapods.org/syntax/podspec.html.
# Run `pod lib lint slate_flutter.podspec` to validate before publishing.
#
Pod::Spec.new do |s|
  s.name             = 'slate_flutter'
  s.version          = '0.1.0'
  s.summary          = "Serves a Flutter app's semantics tree, actions and screenshots to slate over loopback HTTP."
  s.description      = <<-DESC
Serves a Flutter app's semantics tree, actions and screenshots to slate over loopback HTTP.
                       DESC
  s.homepage         = 'https://github.com/mrgnhnt96/slate'
  s.license          = { :file => '../LICENSE' }
  s.author           = 'slate'
  s.source           = { :path => '.' }
  s.source_files = 'slate_flutter/Sources/slate_flutter/**/*'
  s.dependency 'Flutter'
  s.platform = :ios, '15.0'

  # Flutter.framework does not contain a i386 slice.
  s.pod_target_xcconfig = { 'DEFINES_MODULE' => 'YES', 'EXCLUDED_ARCHS[sdk=iphonesimulator*]' => 'i386' }
  s.swift_version = '5.0'

  # If your plugin requires a privacy manifest, for example if it uses any
  # required reason APIs, update the PrivacyInfo.xcprivacy file to describe your
  # plugin's privacy impact, and then uncomment this line. For more information,
  # see https://developer.apple.com/documentation/bundleresources/privacy_manifest_files
  # s.resource_bundles = {'slate_flutter_privacy' => ['slate_flutter/Sources/slate_flutter/PrivacyInfo.xcprivacy']}
end
