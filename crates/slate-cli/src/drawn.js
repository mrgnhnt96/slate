// Reads the text drawn in a picture with Apple's Vision, for `shows`
// (crates/slate-cli/src/drawn.rs). Run as
// `osascript -l JavaScript - <png> <x> <y> <width> <height>`, the area in
// Vision's terms: parts of the picture's width and height, from its
// bottom-left corner. Prints each line of text Vision finds as JSON,
// `{"text", "box": [x, y, width, height]}`; a line that crosses the area's
// edge also has `"chars"`, each character's box, or null where Vision gives
// none.
ObjC.import('Foundation');
ObjC.import('Vision');

function run(argv) {
  const area = argv.slice(1, 5).map(Number);
  const url = $.NSURL.fileURLWithPath(argv[0]);
  const handler = $.VNImageRequestHandler.alloc.initWithURLOptions(url, $());
  const request = $.VNRecognizeTextRequest.alloc.init;
  request.recognitionLevel = $.VNRequestTextRecognitionLevelAccurate;
  // A badge's "3" or a code isn't a word: read what's drawn, as it is.
  request.usesLanguageCorrection = false;
  const error = $();
  if (!handler.performRequestsError($([request]), error)) {
    throw new Error(ObjC.unwrap(error.localizedDescription));
  }
  const box = (rect) => [rect.origin.x, rect.origin.y, rect.size.width, rect.size.height];
  const inside = (b) => b[0] >= area[0] && b[1] >= area[1] && b[0] + b[2] <= area[0] + area[2] && b[1] + b[3] <= area[1] + area[3];
  const apart = (b) => b[0] >= area[0] + area[2] || b[0] + b[2] <= area[0] || b[1] >= area[1] + area[3] || b[1] + b[3] <= area[1];
  const lines = [];
  const results = request.results;
  for (let i = 0; i < results.count; i++) {
    const observation = results.objectAtIndex(i);
    const candidates = observation.topCandidates(1);
    if (candidates.count === 0) continue;
    const candidate = candidates.objectAtIndex(0);
    const line = { text: ObjC.unwrap(candidate.string), box: box(observation.boundingBox) };
    if (apart(line.box)) continue;
    if (!inside(line.box)) {
      line.chars = [];
      for (let at = 0; at < line.text.length; at++) {
        const found = candidate.boundingBoxForRangeError($.NSMakeRange(at, 1), $());
        line.chars.push(found.isNil() ? null : box(found.boundingBox));
      }
    }
    lines.push(line);
  }
  return JSON.stringify(lines);
}
