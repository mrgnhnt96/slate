import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

/// The uids Android lets reach the server: root, under `adb root`, and
/// shell, which `adbd` runs as.
const Set<int> adbUids = {0, 2000};

/// The uid of the process at the other end of a Unix socket, or null when
/// the platform doesn't say: `SO_PEERCRED` on Android and Linux,
/// `LOCAL_PEERCRED` on macOS.
int? peerUid(Socket socket) {
  // Both answers carry the uid at byte 4: Linux's `struct ucred` is
  // { pid, uid, gid }, macOS's `struct xucred` { version, uid, groups... }.
  final (int level, int option, int size) query;
  if (Platform.isAndroid || Platform.isLinux) {
    query = (1, 17, 12); // SOL_SOCKET, SO_PEERCRED, sizeof(struct ucred)
  } else if (Platform.isMacOS || Platform.isIOS) {
    query = (0, 1, 76); // SOL_LOCAL, LOCAL_PEERCRED, sizeof(struct xucred)
  } else {
    return null;
  }
  try {
    final (level, option, size) = query;
    final answer = socket.getRawOption(RawSocketOption(level, option, Uint8List(size)));
    if (answer.length < 8) return null;
    return ByteData.sublistView(answer).getUint32(4, Endian.host);
  } on Object {
    return null;
  }
}

/// Whether [socket]'s peer is `adb`: its uid is shell's or root's.
bool fromAdb(Socket socket) => adbUids.contains(peerUid(socket));

/// A [ServerSocket] that hands on only the connections [allow] lets
/// through, and closes every other one before reading a byte of it.
class GuardedServerSocket extends Stream<Socket> implements ServerSocket {
  GuardedServerSocket(this._inner, this._allow);

  final ServerSocket _inner;
  final bool Function(Socket) _allow;

  @override
  InternetAddress get address => _inner.address;

  @override
  int get port => _inner.port;

  @override
  Future<ServerSocket> close() async {
    await _inner.close();
    return this;
  }

  @override
  StreamSubscription<Socket> listen(
    void Function(Socket socket)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) {
    return _inner
        .where((socket) {
          if (_allow(socket)) return true;
          socket.destroy();
          return false;
        })
        .listen(onData, onError: onError, onDone: onDone, cancelOnError: cancelOnError);
  }
}
