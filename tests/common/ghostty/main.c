// Ghostty's engine with no window, for tests/common/ghostty.rs: libghostty-vt, built from the
// Ghostty the tests run in as one of Ghostty's own examples. It speaks as kitty.py does: it
// starts with a screen as wide and high as its two arguments say, then reads one request a line,
// and writes one answer a line, in JSON. With `--version`, it writes Ghostty's version instead.
// Ref: https://github.com/ghostty-org/ghostty/tree/v1.4.0/example/c-vt-grid-traverse

#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ghostty/vt.h>

static GhosttyTerminal terminal;

// What Ghostty writes back to the program, until the answer to the request passes it on
static char written[1 << 16];
static size_t written_length;

static void write_pty(GhosttyTerminal t, void *userdata, const uint8_t *data, size_t length) {
  (void)t;
  (void)userdata;
  if (written_length + length <= sizeof written) {
    memcpy(written + written_length, data, length);
    written_length += length;
  }
}

// As Ghostty's window answers XTVERSION, with the version of the Ghostty source that build.zig
// was given, since libghostty-vt has a version of its own
static GhosttyString xtversion(GhosttyTerminal t, void *userdata) {
  (void)t;
  (void)userdata;
  const char *name = "ghostty " GHOSTTY_VERSION;
  return (GhosttyString){.ptr = (const uint8_t *)name, .len = strlen(name)};
}

static void answer_written(void) {
  printf("{\"written\": \"");
  for (size_t i = 0; i < written_length; i++) printf("%02x", (unsigned char)written[i]);
  printf("\"}\n");
  written_length = 0;
}

// Writes `codepoint` as UTF-8 inside a JSON string
static void write_codepoint(uint32_t codepoint) {
  if (codepoint == '"' || codepoint == '\\') {
    printf("\\%c", (char)codepoint);
  } else if (codepoint < 0x20) {
    printf("\\u%04x", codepoint);
  } else if (codepoint < 0x80) {
    putchar((int)codepoint);
  } else if (codepoint < 0x800) {
    putchar((int)(0xc0 | codepoint >> 6));
    putchar((int)(0x80 | (codepoint & 0x3f)));
  } else if (codepoint < 0x10000) {
    putchar((int)(0xe0 | codepoint >> 12));
    putchar((int)(0x80 | (codepoint >> 6 & 0x3f)));
    putchar((int)(0x80 | (codepoint & 0x3f)));
  } else {
    putchar((int)(0xf0 | codepoint >> 18));
    putchar((int)(0x80 | (codepoint >> 12 & 0x3f)));
    putchar((int)(0x80 | (codepoint >> 6 & 0x3f)));
    putchar((int)(0x80 | (codepoint & 0x3f)));
  }
}

static void answer_rows(void) {
  uint16_t columns = 0, height = 0, cursor_row = 0;
  size_t total = 0, scrollback = 0;
  ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_COLS, &columns);
  ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_ROWS, &height);
  ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &cursor_row);
  ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_TOTAL_ROWS, &total);
  ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS, &scrollback);
  printf("{\"rows\": [");
  for (size_t y = 0; y < total; y++) {
    printf("%s[\"", y ? ", " : "");
    bool wrapped = false;
    for (uint16_t x = 0; x < columns; x++) {
      GhosttyGridRef ref = {0};
      GhosttyPoint point = {
          .tag = GHOSTTY_POINT_TAG_SCREEN,
          .value = {.coordinate = {.x = x, .y = (uint32_t)y}},
      };
      if (ghostty_terminal_grid_ref(terminal, point, &ref) != GHOSTTY_SUCCESS) continue;
      if (x == 0) {
        GhosttyRow row;
        ghostty_grid_ref_row(&ref, &row);
        ghostty_row_get(row, GHOSTTY_ROW_DATA_WRAP, &wrapped);
      }
      GhosttyCell cell;
      ghostty_grid_ref_cell(&ref, &cell);
      // A wide character's second cell, and the cell a wide character too wide for the row's
      // end leaves, hold no character of their own
      GhosttyCellWide wide = GHOSTTY_CELL_WIDE_NARROW;
      ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, &wide);
      if (wide == GHOSTTY_CELL_WIDE_SPACER_TAIL || wide == GHOSTTY_CELL_WIDE_SPACER_HEAD) continue;
      uint32_t codepoint = 0;
      ghostty_cell_get(cell, GHOSTTY_CELL_DATA_CODEPOINT, &codepoint);
      write_codepoint(codepoint ? codepoint : ' ');
    }
    printf("\", %s]", wrapped ? "true" : "false");
  }
  printf("], \"scrollback_rows\": %zu, \"height\": %u, \"cursor_row\": %u}\n", scrollback, height,
         cursor_row);
}

int main(int argc, char **argv) {
  if (argc == 2 && strcmp(argv[1], "--version") == 0) {
    printf("%s\n", GHOSTTY_VERSION);
    return 0;
  }
  if (argc != 3) return 2;
  uint16_t width = (uint16_t)atoi(argv[1]), height = (uint16_t)atoi(argv[2]);
  if (ghostty_terminal_new(NULL, &terminal, width, height) != GHOSTTY_SUCCESS) return 1;
  ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)write_pty);
  ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_XTVERSION, (const void *)xtversion);
  char *request = NULL;
  size_t capacity = 0;
  while (getline(&request, &capacity, stdin) > 0) {
    if (strncmp(request, "advance ", 8) == 0) {
      const char *hex = request + 8;
      size_t length = strcspn(hex, "\n") / 2;
      uint8_t *bytes = malloc(length);
      for (size_t i = 0; i < length; i++) sscanf(hex + 2 * i, "%2hhx", &bytes[i]);
      ghostty_terminal_vt_write(terminal, bytes, length);
      free(bytes);
      answer_written();
    } else if (strncmp(request, "resize ", 7) == 0) {
      unsigned columns = 0, rows = 0;
      sscanf(request + 7, "%u %u", &columns, &rows);
      // Cells 1 pixel wide and 1 high, as `window_size` in emulated.rs gives the pseudo-terminal
      ghostty_terminal_resize(terminal, (uint16_t)columns, (uint16_t)rows, 1, 1);
      answer_written();
    } else {
      answer_rows();
    }
    fflush(stdout);
  }
  return 0;
}
