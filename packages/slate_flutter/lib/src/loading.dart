/// Something the app is loading, which keeps `slate`'s wait for idle
/// waiting until it's [done]. The app can be still, with nothing to draw,
/// while a fetch is on its way; only the app knows that, so it marks each
/// load a test should wait for:
///
/// ```dart
/// final messages = await SlateLoading.during('the inbox', fetchInbox());
/// ```
///
/// or, for work that ends somewhere else:
///
/// ```dart
/// final loading = SlateLoading('the inbox');
/// // ...
/// loading.done();
/// ```
///
/// A wait for idle that runs out names it: `the app is loading the inbox`.
/// Marking costs a list entry, so it's fine in builds that don't serve.
final class SlateLoading {
  /// Marks [what] as loading until [done].
  SlateLoading(this.what) {
    _marks.add(this);
  }

  /// What's loading, as it reads after `the app is loading`.
  final String what;

  /// Ends the mark. Calling it again does nothing.
  void done() => _marks.remove(this);

  /// Marks [what] as loading while [work] runs, and gives its result.
  static Future<T> during<T>(String what, Future<T> work) async {
    final loading = SlateLoading(what);
    try {
      return await work;
    } finally {
      loading.done();
    }
  }

  static final List<SlateLoading> _marks = [];
}

/// What the app is loading now, oldest first.
List<String> loadingNow() => [for (final mark in SlateLoading._marks) mark.what];
