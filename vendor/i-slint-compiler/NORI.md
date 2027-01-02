# Less generated Rust for the same interface

This is i-slint-compiler 1.19.1 from crates.io, without its tests and benches. The
upstream licenses are in LICENSES. The root manifest patches crates.io and excludes
this copy from the workspace. The changes to the generated code are in `generator/rust.rs`,
`generator/rust_literals.rs` and `generator/rust_code_formatter.rs`. The formatter keeps the
line breaks rustc needs and skips indentation. Other changes make the compiler cheaper to build.
The compiler shares itertools 0.14 with the desktop dependencies.
Three widget sources also omit an empty final line.

Slint's Rust generator writes a type with its own traits, virtual table and closures
for every component. rustc spent most of its time on those copies. This one
writes data and plain functions for a runtime that exists once,
`vendor/i-slint-core/generated_code.rs`. The two must be upgraded together.

- Components are `repr(C)` and start with the same fields, so the runtime finds them
  from an address. What differs between two item trees is in a `TreeInfo`. Each has a
  virtual table of its own there, with the same functions in all: the safe downcasts
  of `vtable` compare its address, so sharing one would let them mix up two types.
- A binding is a function that takes the address of its component. Bindings that
  only read another property, a theme color or a layout's result are data.
- A parent's property is read through a table of field offsets, one per component.
  `property_offset` checks the type of each when the table is compiled.
- Constant properties use `offset_of!` so rustc needn't evaluate a pointer into an
  uninitialized component for each field.
- A `LayoutInfo` that changes some fields of another names only those.
- Numbers are written in the type they are used as. A cast costs rustc a check, and
  parentheses around a whole value cost a lint each.
- Item trees are spread over modules, because rustc does not split a module between
  code generation units.
- Names of statics are upper case. For any other, rustc searches the crate for its uses.

What the runtime can't check, such as an address, the type at an offset or the parent
of a component, is the contract of an `unsafe` function there. rustc compiles one
`unsafe` block per generated function much faster than one per call, so each body is a
single block. A function that trusts its `&self` or an address is `unsafe` too. Components
are in private modules, as with the name of one the app could implement `Drop` or
`Unpin` for it. Keep all three when changing the generator.

Not used by nori's interface, so changed here but never compiled: two-way bindings to
model data, component containers, the system tray and menu bars. The literals assume
`Coord` is `f32`, the default.

When upgrading Slint, apply the changes of `generator/rust.rs` to the new version, run
`cargo test -p nori-desktop`, and compare its pictures (`NORI_DESKTOP_SHOTS`) before and
after. Drop both files if upstream's generated code compiles as fast.

Local Cargo debug builds on macOS and Linux can collect literals as the generator
visits each expression. The UI build script writes their bits and strings to a small
Rust archive and links that archive into the application. Changing just a color or
radius leaves the generated Rust unchanged. The cache can reuse the compiled UI.
CI, previews and releases use the values inline. See `crates/desktop-ui/literals.rs`
for both sides of that interface.

## Less code in the compiler

Generic functions compiled again for each closure or type were much of this crate's cost.
The output is the same byte for byte.

- `sorted_map.rs` stands in for `BTreeMap`. The standard one is compiled for each of 40 map
  types, and its `collect()` brings a stable sort for each iterator. slint-interpreter uses
  these maps too, so build the live preview after changing it.
- Visitors and lookups take a `&mut dyn FnMut`. Where callers pass a closure by value, a
  small generic function calls one that is compiled once.
- `parse_rust_module` avoids `syn::Path`, which contains all of syn's types.
- The lexer looks up only characters outside ASCII in the Unicode tables.

These are independent of the generated code. Drop any that conflict when upgrading.

This fork omits the C++, Python and TypeScript generators and their
optional dependencies. Keep Rust generation and live preview together.
