# Apps on phones, and apps with their own server

A Flutter app with `slate_flutter` (or a GPUI app built with slate) serves the slate protocol. `slate connect` launches it with a fresh token, reaches its port and saves the connection under a name; the other commands reach it with `--to <name>`.

```sh
slate connect --android com.example.app --as phone            # adb: am start, then adb forward
slate connect --simulator com.example.app --as sim             # the booted simulator
slate connect --ios com.example.app --udid <udid> --as dev     # a real iPhone, through iproxy
slate connect --mac --as mac -- target/release/my-app          # a Mac app, hidden
```

slate doesn't boot a simulator or start an emulator: start it first. An app already serving (a debug build prints `slate: serving on 127.0.0.1:7528 with token …`) is reached with `--attach --token <token>`.

```sh
slate tree --to sim                                    # the tree as JSON; --out to save it
slate tree --to sim --select 'listitem in #inbox'      # the nodes a selector picks, with their refs
slate act --to sim '{"press": {"select": "button \"Send\""}}'
slate shot --to sim --out now.png
slate drive --to sim --steps tests/*.slate --out run
slate disconnect --as sim                              # stops the app; --keep-app leaves it running
```

`slate drive --to` first checks that the server does every step in the files (`GET /info` lists them) and plays none if it doesn't.

## Touches the OS sends

On an Android, simulator or iPhone connection, slate can also touch the phone as a finger does, from outside the app. That reaches what the app's server can't: permission prompts, system dialogs, the keyboard, native views, Back and Home.

- `tap #allow like a finger`, `long press #pad for 1s like a finger`, `drag #chip to #bin like a finger`, `scroll #rows by 0, 300 like a finger`.
- `back`, `home`: the phone's buttons. On iOS `back` is an edge swipe.
- `tap os "Allow"`, `tap os "Don't Allow" within 5s`: something the OS draws, found by its label on the OS's own screen. A permission prompt is never in the app's tree.
- A gesture the app turns down (`unsupported`, `no_action`, `out_of_view`) goes to the OS by itself on such a connection.
- The simulator needs idb (`brew install facebook/fb/idb-companion && pipx install fb-idb`); a real iPhone needs uv and iproxy, Developer Mode, and the phone unlocked.

## What slate leaves running

`slate procs` lists what slate started that's still running (companions, workers, instances) and `slate cleanup` quits the instances no run is using. `slate health --to <name>` says whether a connection still answers; when it doesn't, connect again.
