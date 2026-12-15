// The tests a .slate file holds, read line by line as the parser reads
// them: `test "name" @tag {` opens one, a `}` alone on its line closes it.

export interface FoundTest {
  name: string;
  tags: string[];
  /** The line its `test` is on, from 0. */
  line: number;
  /** The column its name's quote is at. */
  column: number;
  /** The line its block closes on, from 0. */
  endLine: number;
}

const OPEN = /^(\s*)test\s+"((?:[^"\\]|\\.)*)"((?:\s+@[\w-]+)*)\s*\{\s*(?:\/\/.*)?$/;

export function findTests(text: string): FoundTest[] {
  const lines = text.split(/\r?\n/);
  const found: FoundTest[] = [];
  for (let at = 0; at < lines.length; at++) {
    const open = OPEN.exec(lines[at]);
    if (!open) {
      continue;
    }
    const name = unquote(open[2]);
    const tags = open[3].trim() === '' ? [] : open[3].trim().split(/\s+/).map((tag) => tag.slice(1));
    const endLine = closing(lines, at);
    found.push({ name, tags, line: at, column: lines[at].indexOf('"'), endLine });
    at = endLine;
  }
  return found;
}

/** The line the block opened on `start` closes on. */
function closing(lines: string[], start: number): number {
  let depth = 0;
  for (let at = start + 1; at < lines.length; at++) {
    const code = withoutComment(lines[at]).trim();
    if (code === '}') {
      if (depth === 0) {
        return at;
      }
      depth--;
    } else if (code.endsWith('{') && !code.startsWith('}')) {
      // `} else {` closes one block and opens the next.
      depth++;
    }
  }
  return lines.length - 1;
}

/** A line without its `//` comment, quotes kept whole. */
export function withoutComment(line: string): string {
  let quoted = false;
  for (let at = 0; at < line.length; at++) {
    const c = line[at];
    if (quoted) {
      if (c === '\\') {
        at++;
      } else if (c === '"') {
        quoted = false;
      }
    } else if (c === '"') {
      quoted = true;
    } else if (c === '/' && line[at + 1] === '/') {
      return line.slice(0, at);
    }
  }
  return line;
}

function unquote(text: string): string {
  return text.replace(/\\(.)/g, (_, c: string) => ({ n: '\n', t: '\t' })[c] ?? c);
}
