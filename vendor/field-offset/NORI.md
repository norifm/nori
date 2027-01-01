# Slint field projections

Based on field-offset 0.3.8 from crates.io, upstream revision
`b9e952d12be13b18dd07997cabdeca0ec5e0c685`. The two upstream licenses are included.

Slint projects thousands of distinct pairs of generated component and field types.
In a debug build rustc emits a separate copy of the projection closure and its
pointer helpers for each pair. The shared projection now borrows the field and
pins that reference directly. It still checks alignment and requires `AllowPin`.
The shared reference uses the same wrapping byte offset as `apply_ptr`.
The mutable projection and the public API are unchanged.

Run the crate’s tests and Miri when updating it. Drop this patch if upstream or
the compiler eliminates those copies in unoptimized builds.
