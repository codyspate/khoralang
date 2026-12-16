"""Writes the hand-built modules `tests/limits.rs` loads, next to this file.

Run with `python3 mkwasm.py`; the output is checked in, so a test never needs
this script, and a change to it shows up as a change to the bytes. Each
module exports its memory and one function `go() -> i64`, and imports at most
the world functions it uses. They are what a hostile author builds without
the Khora toolchain, which is why they are not Khora.
"""
import os

OUT = os.path.dirname(os.path.abspath(__file__))


def uleb(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        out.append(b | (0x80 if n else 0))
        if not n:
            return bytes(out)


def sleb(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        done = (n == 0 and not b & 0x40) or (n == -1 and b & 0x40)
        out.append(b if done else b | 0x80)
        if done:
            return bytes(out)


def vec(items):
    return uleb(len(items)) + b"".join(items)


def name(s):
    return uleb(len(s)) + s.encode()


def section(sid, body):
    return bytes([sid]) + uleb(len(body)) + body


I32, I64, FUNCREF = 0x7F, 0x7E, 0x70


def module(body, imports=(), table=None, data=(), memory_pages=1, params=(), memory64=False):
    """`go(params) -> i64` with `body`; `imports` are (name, params, results) in `env`."""
    types = [(list(params), [I64])] + [(p, r) for _, p, r in imports]
    m = b"\0asm\x01\0\0\0"
    m += section(1, vec([b"\x60" + vec([bytes([p]) for p in ps]) + vec([bytes([r]) for r in rs]) for ps, rs in types]))
    if imports:
        m += section(2, vec([name("env") + name(n) + b"\x00" + uleb(i + 1) for i, (n, _, _) in enumerate(imports)]))
    m += section(3, vec([uleb(0)]))
    if table is not None:
        mn, mx = table
        lim = (b"\x00" + uleb(mn)) if mx is None else (b"\x01" + uleb(mn) + uleb(mx))
        m += section(4, vec([bytes([FUNCREF]) + lim]))
    m += section(5, vec([(b"\x04" if memory64 else b"\x00") + uleb(memory_pages)]))
    go = len(imports)
    m += section(7, vec([name("memory") + b"\x02\x00", name("go") + b"\x00" + uleb(go)]))
    code = b"\x00" + body
    m += section(10, vec([uleb(len(code)) + code]))
    if data:
        m += section(11, vec([b"\x00\x41" + sleb(at) + b"\x0b" + vec([bytes([c]) for c in text]) for at, text in data]))
    return m


def table_grow(delta, times):
    """`table.grow(ref.null func, delta)` `times` times; answers the last grow."""
    body = b""
    for i in range(times):
        body += b"\xd0\x70\x41" + sleb(delta) + b"\xfc" + uleb(15) + b"\x00"
        if i + 1 < times:
            body += b"\x1a"
    return body + b"\xac\x0b"  # i64.extend_i32_s of the last answer


def with_start(start=b"\x00\x01\x0b"):
    """`go() -> i64` answering 7, and a start function (by default a `nop`)
    that runs at instantiation: plugin code entered by `load`, before any
    call."""
    m = b"\0asm\x01\0\0\0"
    m += section(1, vec([b"\x60\x00\x00", b"\x60\x00\x01\x7e"]))
    m += section(3, vec([uleb(0), uleb(1)]))
    m += section(5, vec([b"\x00\x01"]))
    m += section(7, vec([name("memory") + b"\x02\x00", name("go") + b"\x00\x01"]))
    m += section(8, uleb(0))
    go = b"\x00\x42\x07\x0b"
    m += section(10, vec([uleb(len(start)) + start, uleb(len(go)) + go]))
    return m


# go(n): grows memory one 64 KiB page at a time, n times, writing to each new
# page as an allocator would; answers the final size in pages, or -1 at the
# first refused grow. The shape of dlmalloc on wasm, which asks for 64 KiB at
# a time.
GROW_PAGES = (
    b"\x02\x40\x03\x40"                              # block loop
    b"\x20\x00\x50\x0d\x01"                          #   n == 0: break
    b"\x41\x01\x40\x00\x41\x7f\x46"                  #   memory.grow 1 == -1
    b"\x04\x40\x42\x7f\x0f\x0b"                      #   if: return -1
    b"\x3f\x00\x41\x01\x6b\x41\x10\x74"              #   (size - 1) << 16
    b"\x41\x01\x36\x02\x00"                          #   i32.store 1 there
    b"\x20\x00\x42\x01\x7d\x21\x00"                  #   n -= 1
    b"\x0c\x00\x0b\x0b"                              # br loop; end; end
    b"\x3f\x00\xad\x0b"                              # memory.size as i64
)

# go(x): x == 0 asks for 16 pages (refused under a 1 MiB grant: -1), any
# other x is `unreachable`. A refused grow the plugin survives, then an
# unrelated trap.
STALE_REFUSAL = (
    b"\x20\x00\x50\x04\x7e"
    b"\x41\x10\x40\x00\xac"
    b"\x05\x00\x0b\x0b"
)

FS_SIZE = ("khora_host_fs_size", [I32, I64], [I64])
FS_READ = ("khora_host_fs_read", [I32, I64, I32, I64], [I64])
PATH = b"granted/fifo"

MODULES = {
    # Loops for ever.
    "spin": module(b"\x03\x40\x0c\x00\x0b\x42\x00\x0b"),
    # Answers 7 at once: the cheapest call there is.
    "seven": module(b"\x42\x07\x0b"),
    # A 1 GiB initial memory (16384 pages): mapped at instantiation.
    "gib": module(b"\x42\x00\x0b", memory_pages=16384),
    # One grow of 2^28 funcref elements: 2 GiB of host heap if allowed.
    "table_grow_2g": module(table_grow(0x1000_0000, 1), table=(1, None)),
    # Four grows of 2^27: the shape that survives one refused grow.
    "table_grow_4x1g": module(table_grow(0x0800_0000, 4), table=(1, None)),
    # A table whose initial size is 2^28: paid at instantiation.
    "table_initial_2g": module(b"\x42\x00\x0b", table=(0x1000_0000, None)),
    # khora_host_fs_size("granted/fifo")
    "fifo_size": module(b"\x41\x00\x42" + sleb(len(PATH)) + b"\x10\x00\x0b", imports=[FS_SIZE], data=[(0, PATH)]),
    # khora_host_fs_read("granted/fifo", into = 1024, capacity = 64)
    "fifo_read": module(
        b"\x41\x00\x42" + sleb(len(PATH)) + b"\x41" + sleb(1024) + b"\x42" + sleb(64) + b"\x10\x00\x0b",
        imports=[FS_READ],
        data=[(0, PATH)],
    ),
    "grow_pages": module(GROW_PAGES, params=[I64]),
    "stale_refusal": module(STALE_REFUSAL, params=[I64]),
    "start": with_start(),
    # A start function that loops for ever: a load only a deadline or a stop
    # can end.
    "start_spin": with_start(b"\x00\x03\x40\x0c\x00\x0b\x0b"),
    # A memory64 memory: indexed by i64, so not bounded at 4 GiB by its type.
    "memory64": module(b"\x42\x00\x0b", memory64=True),
    # go(a, b, c, d) = a + b + c + d: more arguments than the host calls
    # typed, so the general path.
    "add4": module(b"\x20\x00\x20\x01\x7c\x20\x02\x7c\x20\x03\x7c\x0b", params=[I64, I64, I64, I64]),
}

for key, bytes_ in MODULES.items():
    with open(os.path.join(OUT, key + ".wasm"), "wb") as f:
        f.write(bytes_)
    print(key, len(bytes_))
