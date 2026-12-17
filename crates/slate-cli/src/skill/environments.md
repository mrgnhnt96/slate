# Test environments, needs and builds

An `[env.<name>]` table in `slate.toml` says the device, the build and the permissions the tests need. `slate drive --to <connection> --env <name>` sets the device up that way before the first test, and stops before it when it can't. Connect to the environment's device and app first (`slate skill phones`): the connection has to be on them, and `--env` without `--to` stops the run.

```toml
[env.first-launch]
device = { simulator = "iPhone 16" }      # or { android = "<serial>" }, { ios = "<udid>" }, { mac = true }
app = "com.example.app"                   # package or bundle id
build = "build/ios/iphonesimulator/Runner.app"
permissions = { camera = "not-asked", notifications = "provisional" }
reinstall = "if-needed"                   # may delete and install the app again to reach a state
provides = ["fresh-install", "camera-unasked"]
```

- `slate explain env.<name>.<key>` says what each key takes; `slate explain camera` and `slate explain not-asked` each permission and state.
- `slate env check` reads every environment without a device and exits 2 on an unknown key, permission or state, a `fresh-install` it can't have, or a `build` that isn't there or doesn't answer. Run it after editing one.
- `slate config --env <name>` prints the environment and where each key came from. `slate.local.toml` can give its own `[env.<name>]` keys, for one person's devices.
- `--env` takes one environment on one device: `--parallel` above 1 is refused.
- slate doesn't boot a simulator or start an emulator: one that isn't running stops the run.

## Needs

A test says what it needs; an environment says what it provides. A test whose needs the run's environment doesn't all provide is skipped, and the report says which (`skipped: needs camera-unasked, which env first-launch doesn't provide`).

```text
test "asks for the camera" @scan needs fresh-install, camera-unasked {
  tap #scan
  tap os "Allow" within 10s
  wait for text(#camera) == "Camera: on"
}
```

A need is a name the project picks. `fresh-install` is slate's own: the app was installed afresh by the setup, and the first test that needs it uses it up.

## Builds from anywhere

`[app] path`, an environment's `build` and `slate build fetch <url>` take an https URL. The download is checked (`#sha256=<hex>` at the URL's end, or `--sha256`, pins it), cached in `$SLATE_HOME/builds`, reused while unchanged, and used from the cache with a warning when the server can't be reached. `slate build fetch <url>` prints the cached file's path.
