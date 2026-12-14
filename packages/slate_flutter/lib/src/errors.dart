/// A request the server turns down, with the status and `code` that
/// docs/protocol.md gives for it.
class SlateError implements Exception {
  const SlateError(this.status, this.code, this.message);

  const SlateError.badRequest(String message) : this(400, 'bad_request', message);

  const SlateError.unsupported(String message) : this(501, 'unsupported', message);

  /// The HTTP status.
  final int status;

  /// For programs: the same across versions.
  final String code;

  /// For people: may change.
  final String message;

  Map<String, Object?> toJson() => {
    'error': {'code': code, 'message': message},
  };

  @override
  String toString() => '$status $code: $message';
}
