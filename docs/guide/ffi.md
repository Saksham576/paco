# Calling C

The C ABI is the only way in or out of Paco. An `extern "C"` block declares C
functions, and calling one needs `unsafe`, because the compiler can't check what it
does. Wrap each one in a small safe function:

```paco
module main;

extern "C" {
    fn getpid() -> i32;
    fn strlen(text: *const u8) -> u64;
}

fn process_id() -> i32 {
    unsafe { getpid() }
}

fn c_length(bytes: &[]u8) -> i64 {
    unsafe { strlen(slice_as_ptr(bytes)) as i64 }
}

fn main() {
    print(process_id() > 0);
}
```

- `#[link(name = "z")]` above the block links `libz`. Add `kind = "static"` or
  `kind = "dylib"` to require one form, and a directory to search with `paco build -L`.
  The functions of libc and libm need no `#[link]`.
- A program with an `extern` block is linked to the system's C library. Any other is
  one static file.
- A project must list a dependency that uses `extern` or `unsafe` in the `ffi` field of
  its `paco.mod` (`PACO-E1010`, see `modules`).

## unsafe

An `unsafe { ... }` block is an expression, and allows four more things: reading or
writing through a raw pointer, calling an `unsafe fn`, calling a C function, and reading
a field of a `union`. The
borrow checker works in it as anywhere else. Outside one they are errors:

```paco,error=E0325
module main;

extern "C" {
    fn getpid() -> i32;
}

fn main() {
    print(getpid());
}
```

Raw pointers are for C. To share or change a value in Paco, use `Rc`, `Arc` and the
cells (see `ownership`).

| Safe | Needs `unsafe` |
|---|---|
| `&x as *const T`, `&mut x as *mut T` | `*p` |
| `slice_as_ptr(&s)`, `slice_as_mut_ptr(&mut s)` on a slice | `p.read()` |
| `p.add(n)`, `p.offset(n)`, `p.is_null()` | `p.write(v)` |
| `ptr_null<T>()`, `ptr_null_mut<T>()` | |
| `p as *const u8`, `p as u64` | |

## Types

Use `i32` for a C `int`, `u64` for `size_t`, `f64` for `double`, `*const u8` for
`const char *`, and `*mut u8` for `void *`. A Paco `string` doesn't end in a zero byte:
add one to its bytes before passing it.

A struct or an enum that C sees needs `#[repr(C)]`. It crosses by pointer or by value, as the
C function declares it:

```paco
module main;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
enum Color {
    Red = 4,
    Green,
}

extern "C" {
    fn move_point(point: *mut Point, color: Color);
}

fn move_red(point: &mut Point) {
    unsafe { move_point(point as *mut Point, Color::Red) }
}

fn main() {
    print("ready");
}
```

- `fn scale(p: Point) -> Point;` passes and returns a `#[repr(C)]` struct or union by value. One
  that is `packed`, has an `align(N)`, or holds something C can't take is `PACO-E0371`.
- A field `[T; N]` is C's `T name[N]`. An array isn't passed by value (`PACO-E0370`): take
  `*const T` and pass `a.as_ptr()`, or `*mut T` and `a.as_mut_ptr()`.
- `#[repr(align(N))]` raises the alignment and `#[repr(packed)]` removes the padding;
  both combine with `C`. `size_of<T>()`, `align_of<T>()` and `offset_of<T>(field)` are
  `i64` constants known at compile time: never write a size by hand.
- `#[repr(C)] union Event { kind: u32, key: Key }` binds a C union. Build it with one field,
  `Event { kind: 0 }`; writing a field is safe and reading one needs `unsafe`. For a value
  that is one of several things in Paco itself, use an `enum`.
- Paco frees its memory and C frees its own. Free what a library returns with that
  library's function, usually in a `drop` method.

## Being called from C

`pub extern "C" fn name(..)` exports a function under that name. The name of one is
also a C function pointer, of type `extern "C" fn(..)`. A closure isn't: pass its state
in a `*mut u8`. A panic in a function called from C doesn't reach the C code.

## Tasks

A C function keeps its thread, so other tasks can't use it. Call it in a
`spawn_blocking` (`PACO-L0003` warns about a direct call in a task). A struct that holds
a raw pointer can't go to another task until it is marked `#[task_safe]`, which
promises that the resource can be used from any thread.
