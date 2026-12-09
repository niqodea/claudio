"""kitty's engine with no window, for tests/common/kitty.rs, run in kitty 0.24.0's own Python
with `kitty +runpy`, as kitty's own tests drive it. It starts with a screen as wide and high as
its two arguments say, then reads one request a line, and writes one answer a line, in JSON:

- `advance <hex>` feeds the bytes the program wrote, and answers with what kitty writes back to
  the program, in hex.
- `resize <width> <height>` resizes the screen, as kitty's window does, and answers the same way.
- `rows` answers with the scrollback's rows and the screen's, each with its text and whether it
  wrapped into the next, and with the scrollback's row count, the screen's height and the
  cursor's row.

Ref: https://github.com/kovidgoyal/kitty/blob/v0.24.0/kitty_tests/__init__.py
"""

import json
import sys

from kitty.fast_data_types import Screen, parse_bytes, set_options
from kitty.options.types import defaults

set_options(defaults)


class Window:
    """What kitty's window does for the screen: here only taking what kitty writes back."""

    def __init__(self):
        self.written = bytearray()

    def write(self, data):
        self.written += data

    def __getattr__(self, name):
        return lambda *args, **kwargs: None


def written():
    answer = {'written': window.written.hex()}
    window.written.clear()
    return answer


def read(line):
    return str(line), line.is_continued()


def rows():
    history = screen.historybuf
    # Each call returns the same line, set to the row asked, so each row is read before the next
    lines = [read(history.line(i)) for i in reversed(range(history.count))]
    lines += [read(screen.line(y)) for y in range(screen.lines)]
    # kitty marks a row that continues the one above, which the row above wrapped into
    wraps = [continues for _, continues in lines[1:]] + [False]
    return {
        'rows': [[text, wrapped] for (text, _), wrapped in zip(lines, wraps)],
        'scrollback_rows': history.count,
        'height': screen.lines,
        'cursor_row': screen.cursor.y,
    }


width, height = int(sys.argv[1]), int(sys.argv[2])
window = Window()
# 10,000 rows of scrollback, as Alacritty's engine keeps by default, with cells 1 pixel wide and
# 1 high, as `window_size` in emulated.rs gives the pseudo-terminal
screen = Screen(window, height, width, 10000, 1, 1, 0, window)
for request in sys.stdin:
    name, *arguments = request.split()
    if name == 'advance':
        parse_bytes(screen, bytes.fromhex(arguments[0]))
        answer = written()
    elif name == 'resize':
        screen.resize(int(arguments[1]), int(arguments[0]))
        answer = written()
    else:
        answer = rows()
    print(json.dumps(answer), flush=True)
