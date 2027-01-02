// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Helpers for the code `i-slint-compiler` generates. They are generic over the type of the field
//! only, never over the component it is in, so that a component costs no copy of them.
//!
//! # Safety
//!
//! This module is public, as the generated code is in another crate, but that code is its only
//! user. What the compiler of Slint knows and rustc can't check is the contract of an `unsafe`
//! function or trait here. Each generated function is a single `unsafe` block, since one around
//! each of the tens of thousands of calls is as much work for rustc as the call. Safe code can name
//! all of this, but it can't get at an address, an offset or a type these functions trust:
//!
//! - **Pinned**: a component only ever exists in a [`VRc`], which never moves it or hands out a
//!   `&mut` to it, or behind a [`Pin`] of the caller. Its fields are pinned with it: it has no `Drop`,
//!   and is `Unpin` only if they all are. To implement either takes its name, which is private to
//!   the generated module. Generated functions that take a plain `&self` are `unsafe`, and require
//!   it to be such a component.
//! - **Alive**: an [`Object`] on its own says nothing, and only `unsafe` functions read from one.
//!   [`This`], [`StrongComponent`] and [`WeakComponent`] pair it with the item tree it is in. Their
//!   fields are private and only `unsafe` functions make them from an address.
//! - **Typed**: every item tree has a virtual table of its own, so the checked downcasts of `vtable`
//!   tell them apart. The type of the globals and of a parent come from [`GeneratedTree`] and
//!   [`new_tree`], both `unsafe`. A component that did not go through [`prepare_tree`] has no
//!   [`TreeInfo`] and no parent, and panics where it needs them.
//! - **Laid out**: components are `repr(C)` with a common start, which [`check_tree`] and
//!   [`check_component`] verify at compile time. A [`PlaceOffset`] can only be made from a field.
#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use crate::items::ItemVTable;
use crate::properties::{Property, PropertyHandle};
use core::pin::Pin;
use vtable::HasStaticVTable;

/// Projects a pinned component to its field.
///
/// # Safety
/// `field` must be in a pinned component or global, or be one: it stays where it is until it is
/// dropped, and nothing gets a `&mut` to it before.
#[doc(hidden)]
#[inline(always)]
pub unsafe fn pin_field<T>(field: &T) -> Pin<&T> {
    // Safety: by the contract of this function
    unsafe { Pin::new_unchecked(field) }
}

/// The value of a property of a pinned component.
///
/// # Safety
/// See [`pin_field`].
#[doc(hidden)]
#[inline]
pub unsafe fn get_field<T: Clone>(property: &Property<T>) -> T {
    // Safety: by the contract of this function
    unsafe { pin_field(property) }.get()
}

/// Where a field is in its component, in bytes from the start. Only [`offset`] and
/// [`property_offset`] make one.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct PlaceOffset(usize);

impl PlaceOffset {
    /// The start of any component
    pub const START: Self = Self(0);

    /// The address of the field in the component at `object`. Nothing is read there.
    fn of(self, object: Object) -> Object {
        object.wrapping_byte_add(self.0)
    }
}

/// Marks the properties at `offsets` as constant, see [`Property::set_constant`].
///
/// # Safety
/// There must be a component at `object`, and each offset must be the one of a [`Property`] in it.
pub unsafe fn set_constant_offsets(object: Object, offsets: &[usize]) {
    for &offset in offsets {
        // Safety: a `Property` starts with its handle since it is `repr(C)`.
        unsafe { component::<PropertyHandle>(object.wrapping_byte_add(offset)) }.set_constant();
    }
}

/// Where `field` is in the component at `object`.
///
/// # Safety
/// `field` must point into the allocation at `object`, which needs no value.
pub const unsafe fn offset(object: Object, field: *const ()) -> PlaceOffset {
    // Safety: by the contract of this function
    let offset = unsafe { field.byte_offset_from(object) };
    assert!(offset >= 0, "the field is before its component");
    PlaceOffset(offset as usize)
}

/// Like [`offset`]. The generated code later reads a `Property<T>` there, which this checks.
///
/// # Safety
/// See [`offset`].
pub const unsafe fn property_offset<T>(object: Object, field: *const Property<T>) -> PlaceOffset {
    // Safety: by the contract of this function
    unsafe { offset(object, field as *const ()) }
}

/// The value of a length
///
/// # Safety
/// See [`pin_field`].
#[doc(hidden)]
#[inline]
pub unsafe fn length(property: &Property<LogicalLength>) -> Coord {
    // Safety: by the contract of this function
    unsafe { get_field(property) }.get()
}

/// The value at `index` of what a layout computed
///
/// # Safety
/// See [`pin_field`].
#[doc(hidden)]
#[inline]
pub unsafe fn cache(cache: &Property<SharedVector<Coord>>, index: usize) -> Coord {
    // Safety: by the contract of this function
    let cache = unsafe { get_field(cache) };
    cache[index]
}

/// The value at `offset` from where the values for a repeated element start, which is at `index`.
/// 0 when the element is newer than the layout.
///
/// # Safety
/// See [`pin_field`].
#[doc(hidden)]
#[inline]
pub unsafe fn cache_of_repeated(
    cache: &Property<SharedVector<Coord>>,
    index: usize,
    offset: usize,
) -> Coord {
    // Safety: by the contract of this function
    let cache = unsafe { get_field(cache) };
    cache.get(cache[index] as usize + offset).copied().unwrap_or_default()
}

/// A [`LayoutInfo`](crate::layout::LayoutInfo) with these fields
#[doc(hidden)]
#[inline]
pub const fn layout_info(
    max: Coord,
    max_percent: Coord,
    min: Coord,
    min_percent: Coord,
    preferred: Coord,
    stretch: f32,
) -> crate::layout::LayoutInfo {
    crate::layout::LayoutInfo { max, max_percent, min, min_percent, preferred, stretch }
}

// ---------------------------------------------------------------------------------------------
// Components
//
// Every component the compiler generates starts with a `ComponentBase`, and every component that
// is an item tree of its own continues with a `TreeLink`. Both are `repr(C)`, as the components
// are, so the functions here find them from the address of the component alone. What differs
// between two item trees is data, in a `TreeInfo`: their virtual tables point to the same
// functions, and the code below exists once instead of once per item tree.

use crate::accessibility::{
    AccessibilityAction, AccessibleStringProperty, SupportedAccessibilityAction,
};
use crate::api::PlatformError;
use crate::callbacks::Callback;
use crate::context::SlintContext;
use crate::item_tree::{
    IndexRange, ItemRc, ItemTreeNode, ItemTreeRc, ItemTreeVTable, ItemTreeWeak, ItemVisitorVTable,
    TraversalOrder, VisitChildrenResult,
};
use crate::items::{AccessibleRole, ItemRef, PropertyAnimation};
use crate::layout::{LayoutInfo, Orientation};
use crate::lengths::{LogicalLength, LogicalRect};
use crate::model::{RepeatedItemTree, Repeater};
use crate::window::WindowAdapterRc;
use crate::{Coord, SharedString, SharedVector};
use alloc::rc::Rc;
use core::cell::{Cell, OnceCell};
use core::ptr::NonNull;
use vtable::{VRc, VRef, VRefMut};

/// The address of a component, whose type only the code it is passed to knows.
pub type Object = *const ();

/// The component at `object`.
///
/// # Safety
/// `object` must be the address of a `C` that outlives the returned reference, and that nothing has
/// a `&mut` to meanwhile.
#[inline(always)]
pub unsafe fn component<'a, C>(object: Object) -> &'a C {
    // Safety: by the contract of this function
    unsafe { &*(object as *const C) }
}

/// What the code here needs from the `SharedGlobals` of the generated code.
pub trait GeneratedGlobals: 'static {
    /// The window of the item trees, if there is one already.
    fn existing_window_adapter(&self) -> Option<WindowAdapterRc>;
    /// The window of the item trees, created when there is none. `None` if they never have one.
    fn create_window_adapter(&self) -> Option<WindowAdapterRc>;
    /// The context the component was created with.
    fn slint_context(&self) -> &SlintContext;
}

/// Debug builds check the generator's component and field types before dereferencing an
/// erased address. A tag takes no space in optimized builds without debug assertions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ComponentTag(#[cfg(debug_assertions)] core::any::TypeId);

impl ComponentTag {
    /// Identifies a component or a property value in this program.
    pub const fn of<T: 'static>() -> Self {
        Self(#[cfg(debug_assertions)] core::any::TypeId::of::<T>())
    }
}

/// A property accessed through the table of a possibly distant component.
#[derive(Clone, Copy)]
pub struct BoundField {
    offset: PlaceOffset,
    owner: ComponentTag,
    value: ComponentTag,
}

/// # Safety
/// As for [`property_offset`], and `object` points to the start of the component.
pub const unsafe fn bound_field<T: 'static, C: 'static>(
    object: *const C,
    field: *const Property<T>,
) -> BoundField {
    BoundField {
        // Safety: by the contract of this function
        offset: unsafe { property_offset(object.cast(), field) },
        owner: ComponentTag::of::<C>(),
        value: ComponentTag::of::<T>(),
    }
}

/// A component during its initialization, or that of something within it.
///
/// Invariant: `object` is the address of a component within the allocation of `tree`.
#[derive(Clone, Copy)]
pub struct This<'a> {
    owner: ComponentTag,
    tree: &'a ItemTreeRc,
    object: Object,
}

impl<'a> This<'a> {
    /// The address of the component. It is there for `'a`.
    #[inline]
    pub fn object(&self) -> Object {
        self.object
    }

    /// The part at `object` of the same item tree
    ///
    /// # Safety
    /// `object` must be the address of a component that is a field of this one.
    pub unsafe fn part<C: 'static>(&self, object: *const C) -> This<'a> {
        This { tree: self.tree, object: object.cast(), owner: ComponentTag::of::<C>() }
    }

    /// The root component of `tree`
    fn root(tree: &'a ItemTreeRc, owner: ComponentTag) -> Self {
        This { tree, object: root_object(tree), owner }
    }

    fn downgrade(&self) -> WeakComponent {
        WeakComponent { tree: VRc::downgrade(self.tree), object: self.object, owner: self.owner }
    }
}

/// A component and a strong reference to the item tree that holds it.
///
/// Invariant: `object` is the address of a component within the allocation of `tree`. It is a `C`,
/// or `C` is `()`.
pub struct StrongComponent<C = ()> {
    owner: ComponentTag,
    tree: ItemTreeRc,
    object: *const C,
}

impl StrongComponent {
    /// For a call that expects a [`This`]
    pub fn this(&self) -> This<'_> {
        This { tree: &self.tree, object: self.object, owner: self.owner }
    }
}

impl<C: HasStaticVTable<ItemTreeVTable> + 'static> StrongComponent<C> {
    /// The root component of `tree`, which must be a `C`.
    pub fn root(tree: &ItemTreeRc) -> Self {
        let object: *const C = VRc::borrow(tree).downcast::<C>().expect("another component");
        Self { object, tree: tree.clone(), owner: ComponentTag::of::<C>() }
    }
}

impl<C> core::ops::Deref for StrongComponent<C> {
    type Target = C;
    #[inline]
    fn deref(&self) -> &C {
        // Safety: `object` is within the item tree `self.tree` keeps alive
        unsafe { &*self.object }
    }
}

/// Like [`StrongComponent`], without keeping the item tree alive.
///
/// Invariant: while `tree` can be upgraded, `object` is the address of a component within it.
#[derive(Clone)]
pub struct WeakComponent {
    owner: ComponentTag,
    tree: ItemTreeWeak,
    object: Object,
}

impl Default for WeakComponent {
    fn default() -> Self {
        Self { tree: Default::default(), object: core::ptr::null(), owner: ComponentTag::of::<()>() }
    }
}

impl WeakComponent {
    /// The component, unless it is gone.
    ///
    /// # Safety
    /// `C` must be the type of the component or `()`.
    #[inline]
    pub unsafe fn upgrade<C: 'static>(&self) -> Option<StrongComponent<C>> {
        let tree = self.tree.upgrade()?;
        debug_assert!(ComponentTag::of::<C>() == ComponentTag::of::<()>() || self.owner == ComponentTag::of::<C>());
        Some(StrongComponent { tree, object: self.object.cast(), owner: self.owner })
    }
}

/// The start of every generated component.
#[repr(C)]
pub struct ComponentBase<G> {
    weak: OnceCell<WeakComponent>,
    globals: OnceCell<Rc<G>>,
    /// The index of the root item of the component in the item tree
    pub tree_index: Cell<u32>,
    /// The index of the first child of that item
    pub tree_index_of_first_child: Cell<u32>,
}

impl<G> Default for ComponentBase<G> {
    fn default() -> Self {
        Self {
            weak: OnceCell::new(),
            globals: OnceCell::new(),
            tree_index: Cell::new(0),
            tree_index_of_first_child: Cell::new(0),
        }
    }
}

impl<G> ComponentBase<G> {
    /// Called first when the component is initialized.
    ///
    /// # Safety
    /// `this` must be the component that starts with this `ComponentBase`.
    pub unsafe fn start(
        &self,
        this: This,
        globals: Rc<G>,
        tree_index: u32,
        tree_index_of_first_child: u32,
    ) {
        let _ = self.weak.set(this.downgrade());
        // An item tree has them before, for its items
        let _ = self.globals.set(globals);
        self.tree_index.set(tree_index);
        self.tree_index_of_first_child.set(tree_index_of_first_child);
    }

    /// The globals of the component
    #[inline]
    pub fn globals(&self) -> &Rc<G> {
        self.globals.get().unwrap()
    }

    /// A weak reference to the component
    pub fn weak(&self) -> WeakComponent {
        self.weak.get().unwrap().clone()
    }

    /// The component, to initialize something within it
    pub fn strong(&self) -> StrongComponent {
        // Safety: any component is a `()`
        unsafe { self.weak.get().unwrap().upgrade() }.unwrap()
    }

    /// The item tree the component is part of
    pub fn origin(&self) -> ItemTreeRc {
        self.weak.get().unwrap().tree.upgrade().unwrap()
    }

    /// The item at `index` within the component: 0 is its root, and its children follow.
    pub fn item(&self, index: u32) -> ItemRc {
        let index = match index {
            0 => self.tree_index.get(),
            _ => self.tree_index_of_first_child.get() + index - 1,
        };
        ItemRc::new(self.origin(), index)
    }
}

/// The second part of every generated component that is an item tree of its own.
#[repr(C)]
pub struct TreeLink<G: 'static> {
    info: Cell<Option<&'static TreeInfo<G>>>,
    parent: OnceCell<WeakComponent>,
}

impl<G> Default for TreeLink<G> {
    fn default() -> Self {
        Self { info: Cell::new(None), parent: OnceCell::new() }
    }
}

impl<G> TreeLink<G> {
    /// The component that instantiated the item tree
    #[inline]
    pub fn parent(&self) -> &WeakComponent {
        self.parent.get().unwrap()
    }
}

/// Both of the above, as they are laid out at the start of an item tree.
#[repr(C)]
struct TreeHead<G: 'static> {
    base: ComponentBase<G>,
    link: TreeLink<G>,
}

impl<G> TreeHead<G> {
    fn info(&self) -> &'static TreeInfo<G> {
        self.link.info.get().unwrap()
    }
}

/// A component that is an item tree of its own.
///
/// # Safety
/// - The type must be `repr(C)` and start with a [`ComponentBase`] and a [`TreeLink`] for `G`, as
///   [`check_tree`] verifies. Its fields must be pinned with it: no `Drop`, and no `Unpin` by hand.
/// - Its virtual table must be the one in `INFO`, which must be a `static`, and not be that of any
///   other type.
/// - `INFO` must describe it. Its functions must be sound to call with the address of a live, pinned
///   component of this type, and [`TreeInfo::init`] and [`TreeInfo::user_init`] with a [`This`] of
///   one. Its offsets must be those of fields of this type: of the items, of a `Property<i32>` for
///   the index, and of what [`Dynamic`] says for the dynamic nodes. `drop` and `layout` must be those
///   of the type.
pub unsafe trait GeneratedTree<G: 'static>:
    HasStaticVTable<ItemTreeVTable> + Default + 'static
{
    /// What sets this item tree apart
    const INFO: &'static TreeInfo<G>;
}

/// Fails to compile unless a component starts with its `base`.
///
/// # Safety
/// `base` must point into the allocation at `object`, which needs no value.
pub const unsafe fn check_component<G>(object: Object, base: *const ComponentBase<G>) {
    // Safety: by the contract of this function
    let base = unsafe { offset(object, base as *const ()) };
    assert!(base.0 == 0, "a component starts with its ComponentBase");
}

/// Fails to compile unless a component starts with a `base` and a `link`, as the code here expects
/// of an item tree.
///
/// # Safety
/// Both must point into the allocation at `object`, which needs no value.
pub const unsafe fn check_tree<G>(
    object: Object,
    base: *const ComponentBase<G>,
    link: *const TreeLink<G>,
) {
    // Safety: by the contract of this function
    let link = unsafe {
        check_component(object, base);
        offset(object, link as *const ())
    };
    assert!(
        link.0 == core::mem::offset_of!(TreeHead<G>, link),
        "an item tree has its TreeLink next"
    );
}

/// Where the item tree appears in the one it was instantiated from.
#[derive(Clone, Copy)]
pub enum ParentNode {
    /// It is the root component or a menu.
    None,
    /// A popup
    Root,
    /// It is an instance of the repeater with this index in the component.
    Repeater(u32),
}

/// Keep the field names out of the generated Rust for every node of the window.
pub const fn item_node(
    is_accessible: bool,
    children_count: u32,
    children_index: u32,
    parent_index: u32,
    item_array_index: u32,
) -> ItemTreeNode {
    ItemTreeNode::Item { is_accessible, children_count, children_index, parent_index, item_array_index }
}

/// A placeholder for the children of a repeater.
pub const fn dynamic_node(index: u32, parent_index: u32) -> ItemTreeNode {
    ItemTreeNode::DynamicTree { index, parent_index }
}

/// An item at `offset` bytes from the start of the component.
pub struct ItemPlace {
    vtable: &'static ItemVTable,
    offset: PlaceOffset,
}

/// The place of `item` in the component at `object`.
///
/// # Safety
/// See [`offset`].
pub const unsafe fn item_place<X: HasStaticVTable<ItemVTable>>(
    object: Object,
    item: *const X,
) -> ItemPlace {
    // Safety: by the contract of this function
    ItemPlace { vtable: X::STATIC_VTABLE, offset: unsafe { offset(object, item as *const ()) } }
}

/// Everything that sets a generated item tree apart from the others. Functions that are `None`
/// do what an item tree without the feature in question does.
///
/// Anything can make one: it takes a [`GeneratedTree`] for it to be used.
pub struct TreeInfo<G: 'static> {
    /// Type of the component this table describes.
    pub owner: ComponentTag,
    /// The virtual table of the item tree, made by [`tree_vtable`]. Downcasts compare its address.
    pub vtable: ItemTreeVTable,
    /// The nodes of the item tree
    pub nodes: &'static [ItemTreeNode],
    /// The items of these nodes
    pub items: &'static [ItemPlace],
    /// What instantiates the dynamic nodes
    pub dynamic: &'static [Dynamic<G>],
    /// Where the item tree is in its parent
    pub parent_node: ParentNode,
    /// Initializes the component.
    pub init: unsafe fn(This, Rc<G>, u32, u32) -> Result<(), PlatformError>,
    /// Runs the `init` code of the component.
    pub user_init: Option<unsafe fn(This)>,
    /// Drops the component in place.
    pub drop: unsafe fn(*mut ()),
    /// The layout of the component in memory
    pub layout: core::alloc::Layout,
    /// The offset of the `Property<i32>` with the index of the instance
    pub subtree_index: Option<PlaceOffset>,
    /// See [`ItemTreeVTable::layout_info`]
    pub layout_info: unsafe fn(Object, Orientation) -> LayoutInfo,
    /// See [`ItemTreeVTable::item_geometry`]
    pub item_geometry: unsafe fn(Object, u32) -> LogicalRect,
    /// The accessibility of the items
    pub accessibility: Option<Accessibility>,
    /// What the compiler knows about the elements, when it kept that
    pub debug_info: Option<DebugInfo>,
    /// The nodes whose children are visited in the order of their `z`
    pub z_sorted: &'static [isize],
    /// Pushes the child, its instance and the `z` of each child of such a node.
    pub collect_z: Option<unsafe fn(Object, isize, &mut dyn FnMut(u32, Option<u32>, f32))>,
}

/// See the functions with the same names in [`ItemTreeVTable`].
pub struct Accessibility {
    #[allow(missing_docs)]
    pub role: unsafe fn(Object, u32) -> AccessibleRole,
    #[allow(missing_docs)]
    pub string_property:
        unsafe fn(Object, u32, AccessibleStringProperty, &mut SharedString) -> bool,
    #[allow(missing_docs)]
    pub action: unsafe fn(Object, u32, &AccessibilityAction),
    #[allow(missing_docs)]
    pub supported_actions: unsafe fn(Object, u32) -> SupportedAccessibilityAction,
}

/// See the functions with the same names in [`ItemTreeVTable`].
pub struct DebugInfo {
    #[allow(missing_docs)]
    pub element_infos: Option<unsafe fn(Object, u32) -> Option<SharedString>>,
    #[allow(missing_docs)]
    pub testable_properties: Option<unsafe fn(Object, u32) -> Option<SharedString>>,
    #[allow(missing_docs)]
    pub testable_property_value: Option<unsafe fn(Object, u32, &str) -> Option<SharedString>>,
}

/// Lets a function take the address of its component. Costs nothing, as both are one pointer. What
/// the function requires of the component it still does, on top of it being at that address.
macro_rules! erase {
    ($(#[$doc:meta])* $name:ident: unsafe fn(&C $(, $arg:ty)*) $(-> $ret:ty)?) => {
        $(#[$doc])*
        pub const fn $name<C>(
            f: unsafe fn(&C $(, $arg)*) $(-> $ret)?,
        ) -> unsafe fn(Object $(, $arg)*) $(-> $ret)? {
            // Safety: a reference to a sized type and a raw pointer are passed the same way. The
            // result is as unsafe to call as a function that takes the address of a `C`.
            unsafe { core::mem::transmute(f) }
        }
    };
}
erase!(
    /// For [`TreeInfo::layout_info`]
    erase_layout_info: unsafe fn(&C, Orientation) -> LayoutInfo
);
erase!(
    /// For [`TreeInfo::item_geometry`]
    erase_item_geometry: unsafe fn(&C, u32) -> LogicalRect
);
erase!(
    /// For [`Accessibility::role`]
    erase_role: unsafe fn(&C, u32) -> AccessibleRole
);
erase!(
    /// For [`Accessibility::string_property`]
    erase_string_property: unsafe fn(&C, u32, AccessibleStringProperty, &mut SharedString) -> bool
);
erase!(
    /// For [`Accessibility::action`]
    erase_action: unsafe fn(&C, u32, &AccessibilityAction)
);
erase!(
    /// For [`Accessibility::supported_actions`]
    erase_supported_actions: unsafe fn(&C, u32) -> SupportedAccessibilityAction
);
erase!(
    /// For [`DebugInfo::element_infos`] and [`DebugInfo::testable_properties`]
    erase_element_info: unsafe fn(&C, u32) -> Option<SharedString>
);
erase!(
    /// For [`DebugInfo::testable_property_value`]
    erase_property_value: unsafe fn(&C, u32, &str) -> Option<SharedString>
);
erase!(
    /// For [`TreeInfo::collect_z`]
    erase_collect_z: unsafe fn(&C, isize, &mut dyn FnMut(u32, Option<u32>, f32))
);
erase!(
    /// For [`CustomRepeater::visit`]
    erase_visit: unsafe fn(&C, TraversalOrder, VRefMut<'_, ItemVisitorVTable>) -> VisitChildrenResult
);
erase!(
    /// For [`CustomRepeater::range`]
    erase_range: unsafe fn(&C) -> IndexRange
);
erase!(
    /// For [`CustomRepeater::instance`]
    erase_instance: unsafe fn(&C, usize) -> ItemTreeWeak
);
erase!(
    /// For [`CustomRepeater::ensure_instantiated`]
    erase_ensure_instantiated: unsafe fn(&C) -> bool
);

/// For [`TreeInfo::drop`]
pub const fn erase_drop<C>() -> unsafe fn(*mut ()) {
    // Safety: both are one pointer, and the function is as unsafe as before
    unsafe { core::mem::transmute(core::ptr::drop_in_place::<C> as unsafe fn(*mut C)) }
}

/// The dynamic nodes `first..=last` of a component. A component has them in the order of the nodes.
pub struct Dynamic<G: 'static> {
    /// The index of the first one
    pub first: u32,
    /// The index of the last one
    pub last: u32,
    /// Where what instantiates them is in the component
    pub offset: PlaceOffset,
    /// What that is
    pub kind: DynamicKind<G>,
}

/// What instantiates a dynamic node. The type must be the one at [`Dynamic::offset`], and the item
/// trees it creates must be generated for the component that has the [`Dynamic`] as their parent.
pub enum DynamicKind<G: 'static> {
    /// A [`Conditional`](crate::model::Conditional), and the function that creates its instance
    Conditional(NewTree<G>),
    /// A [`Repeater`]
    Repeater(&'static RepeaterInfo<G>),
    /// A list view or a container, with functions of the component
    Custom(&'static CustomRepeater),
    /// A component with dynamic nodes of its own
    Component(&'static [Dynamic<G>]),
}

/// Creates an item tree for the component it is instantiated from, whose globals it uses. See
/// [`new_tree`] for what it requires.
pub type NewTree<G> = unsafe fn(WeakComponent, Rc<G>) -> ItemTreeRc;

/// The functions of a [`Repeater`], called with its address.
pub struct RepeaterInfo<G: 'static> {
    visit: unsafe fn(Object, TraversalOrder, VRefMut<'_, ItemVisitorVTable>) -> VisitChildrenResult,
    range: unsafe fn(Object) -> IndexRange,
    instance: unsafe fn(Object, usize) -> Option<ItemTreeRc>,
    /// Also takes the component the item trees are instantiated from
    ensure_instantiated: unsafe fn(Object, &ComponentBase<G>) -> bool,
}

/// Functions of the component for one dynamic node
pub struct CustomRepeater {
    #[allow(missing_docs)]
    pub visit:
        unsafe fn(Object, TraversalOrder, VRefMut<'_, ItemVisitorVTable>) -> VisitChildrenResult,
    #[allow(missing_docs)]
    pub range: unsafe fn(Object) -> IndexRange,
    #[allow(missing_docs)]
    pub instance: unsafe fn(Object, usize) -> ItemTreeWeak,
    #[allow(missing_docs)]
    pub ensure_instantiated: unsafe fn(Object) -> bool,
}

/// The functions of a `Repeater<C>`
pub struct RepeaterFunctions<C>(core::marker::PhantomData<C>);

impl<C: RepeatedItemTree> RepeaterFunctions<C> {
    /// The functions, for a component whose globals are a `G`
    pub const fn info<G: GeneratedGlobals>() -> RepeaterInfo<G>
    where
        C: GeneratedTree<G>,
    {
        /// # Safety
        /// There must be a `Repeater<C>` of a pinned component at `object`.
        unsafe fn repeater<'a, C: RepeatedItemTree>(object: Object) -> Pin<&'a Repeater<C>> {
            // Safety: by the contract of this function
            unsafe { pin_field(component(object)) }
        }
        // Safety: by the contract of `DynamicKind`, which the callers of these functions rely on.
        // The closures are `unsafe` to call, as their types in `RepeaterInfo` say.
        unsafe {
            RepeaterInfo {
                visit: |object, order, visitor| repeater::<C>(object).visit(order, visitor),
                range: |object| {
                    let repeater = repeater::<C>(object);
                    repeater.track_instance_changes();
                    repeater.range().into()
                },
                instance: |object, index| repeater::<C>(object).dyn_instance_at(index),
                ensure_instantiated: |object, parent| {
                    repeater::<C>(object).dyn_ensure_updated(&|| {
                        new_tree::<C, G>(parent.weak(), parent.globals().clone())
                    })
                },
            }
        }
    }
}

/// Creates the item tree `C`, for the component it is instantiated from.
///
/// # Safety
/// `parent` must be of the type `C` is generated to be instantiated from: the code of `C` reads the
/// fields of that type there, and of the parents of that component in turn.
pub unsafe fn new_tree<C: GeneratedTree<G>, G: GeneratedGlobals>(
    parent: WeakComponent,
    globals: Rc<G>,
) -> ItemTreeRc {
    let tree = VRc::into_dyn(VRc::new(C::default()));
    // Safety: `INFO` is that of a `C`, and the parent is right by the contract of this function
    unsafe {
        prepare_tree(&tree, C::INFO, Some(parent), globals);
        init_tree::<G>(&tree).unwrap();
    }
    tree
}

/// Creates the item tree `C`, which no component instantiates. One that is generated to have a
/// parent panics when it needs it.
pub fn new_root_tree<C: GeneratedTree<G>, G: GeneratedGlobals>(globals: Rc<G>) -> ItemTreeRc {
    let tree = VRc::into_dyn(VRc::new(C::default()));
    // Safety: `INFO` is that of a `C`, and there is no parent of a wrong type
    unsafe {
        prepare_tree(&tree, C::INFO, None, globals);
        init_tree::<G>(&tree).unwrap();
    }
    tree
}

fn root_object(tree: &ItemTreeRc) -> Object {
    VRef::as_ptr(VRc::borrow(tree)).as_ptr() as Object
}

/// The start of `tree`.
///
/// # Safety
/// `tree` must be a [`GeneratedTree`] for `G`, which all those of one compilation are.
unsafe fn tree_head<G>(tree: &ItemTreeRc) -> &TreeHead<G> {
    // Safety: a `GeneratedTree` starts with a `TreeHead`
    unsafe { component(root_object(tree)) }
}

/// Gives `tree`, which was just created, what it needs before [`init_tree`].
///
/// # Safety
/// `info` must be the [`GeneratedTree::INFO`] of the type of `tree`. For `parent`, see [`new_tree`].
pub unsafe fn prepare_tree<G: GeneratedGlobals>(
    tree: &ItemTreeRc,
    info: &'static TreeInfo<G>,
    parent: Option<WeakComponent>,
    globals: Rc<G>,
) {
    // Safety: something with a `TreeInfo<G>` is a `GeneratedTree<G>`
    let head = unsafe { tree_head::<G>(tree) };
    head.link.info.set(Some(info));
    if let Some(parent) = parent {
        let _ = head.link.parent.set(parent);
    }
    // The items reach the context through the globals while they are registered.
    let _ = head.base.globals.set(globals);
}

/// Registers the items of `tree` and initializes the component. See [`prepare_tree`].
///
/// # Safety
/// `tree` must be a [`GeneratedTree`] for `G`.
pub unsafe fn init_tree<G: GeneratedGlobals>(tree: &ItemTreeRc) -> Result<(), PlatformError> {
    // Safety: by the contract of this function
    let head = unsafe { tree_head::<G>(tree) };
    let (info, globals) = (head.info(), head.base.globals());
    crate::item_tree::register_item_tree(tree, globals.existing_window_adapter());
    // Safety: `info` is that of `tree` by the contract of `prepare_tree`
    unsafe { (info.init)(This::root(tree, info.owner), globals.clone(), 0, 1) }
}

/// Runs the `init` code of `tree`, once it is where it belongs.
///
/// # Safety
/// `tree` must be a [`GeneratedTree`] for `G`.
pub unsafe fn user_init_tree<G: GeneratedGlobals>(tree: &ItemTreeRc) {
    // Safety: by the contract of this function
    let head = unsafe { tree_head::<G>(tree) };
    if let Some(user_init) = head.info().user_init {
        // Safety: as in `init_tree`
        unsafe { user_init(This::root(tree, head.info().owner)) }
    }
}

/// The `Conditional` at `object`, without the type of its instance.
///
/// # Safety
/// There must be a `Conditional` of a pinned component there.
unsafe fn conditional<'a>(object: Object) -> Pin<&'a crate::model::ConditionalInner> {
    // Safety: `Conditional` is `repr(transparent)`
    unsafe { pin_field(component(object)) }
}

/// Calls `f` with the entry for the node `index`, and the address of the component that entry is of.
/// Reads nothing there: if `entries` are of the component at `object`, those `f` gets match too.
fn with_dynamic<G, R>(
    mut entries: &'static [Dynamic<G>],
    mut object: Object,
    mut index: u32,
    f: impl FnOnce(&'static Dynamic<G>, Object) -> R,
) -> R {
    loop {
        // The root window has a hundred, and each frame looks up all of them
        let entry = entries
            .get(entries.partition_point(|entry| entry.last < index))
            .filter(|entry| entry.first <= index)
            .unwrap_or_else(|| panic!("invalid dyn_index {index}"));
        let DynamicKind::Component(children) = entry.kind else {
            return f(entry, object);
        };
        entries = children;
        object = entry.offset.of(object);
        index -= entry.first;
    }
}

/// # Safety
/// `entries` must be those of the live, pinned component at `object`.
unsafe fn visit_dynamic<G>(
    entries: &'static [Dynamic<G>],
    object: Object,
    order: TraversalOrder,
    visitor: VRefMut<'_, ItemVisitorVTable>,
    index: u32,
) -> VisitChildrenResult {
    with_dynamic(entries, object, index, |entry, object| {
        let place = entry.offset.of(object);
        // Safety: the entry is that of the component at `object`
        unsafe {
            match &entry.kind {
                DynamicKind::Conditional(_) => {
                    let conditional = conditional(place);
                    conditional.track_model_changes();
                    conditional.visit(order, visitor)
                }
                DynamicKind::Repeater(info) => (info.visit)(place, order, visitor),
                DynamicKind::Custom(custom) => (custom.visit)(object, order, visitor),
                DynamicKind::Component(_) => unreachable!(),
            }
        }
    })
}

/// # Safety
/// See [`visit_dynamic`]. The component must be generated for `G`.
unsafe fn ensure_dynamic<G: GeneratedGlobals>(
    entries: &'static [Dynamic<G>],
    object: Object,
) -> bool {
    let mut changed = false;
    for entry in entries {
        let place = entry.offset.of(object);
        // Safety: the entry is that of the component at `object`, which starts with its
        // `ComponentBase`. The item trees created here are instantiated from that component.
        changed |= unsafe {
            let base = component::<ComponentBase<G>>(object);
            match &entry.kind {
                DynamicKind::Conditional(new) => conditional(place)
                    .ensure_updated(&|| new(base.weak(), base.globals().clone()), &|instance| {
                        user_init_tree::<G>(instance)
                    }),
                DynamicKind::Repeater(info) => (info.ensure_instantiated)(place, base),
                DynamicKind::Custom(custom) => (custom.ensure_instantiated)(object),
                DynamicKind::Component(children) => ensure_dynamic(children, place),
            }
        };
    }
    changed
}

type TreePin<'a> = Pin<VRef<'a, ItemTreeVTable>>;

fn object_of(tree: TreePin<'_>) -> Object {
    // Safety: nothing is moved out of it
    VRef::as_ptr(unsafe { Pin::into_inner_unchecked(tree) }).as_ptr() as Object
}

/// The start of a generated item tree.
///
/// # Safety
/// `tree` must be a [`GeneratedTree`] for `G`.
unsafe fn head_of<'a, G>(tree: TreePin<'a>) -> &'a TreeHead<G> {
    // Safety: a `GeneratedTree` starts with a `TreeHead`
    unsafe { component(object_of(tree)) }
}

/// A virtual table for a generated item tree. They all have the same functions, but each item tree
/// needs a `static` of its own, in its [`TreeInfo`]: that is how downcasts tell them apart.
pub const fn tree_vtable<G: GeneratedGlobals>() -> ItemTreeVTable {
    // Safety: the functions of a virtual table are `unsafe`, and only called with a type that has it
    // as its `HasStaticVTable`. That makes `tree` a `GeneratedTree<G>`. It is alive and pinned
    // during the call, and so what `object_of` returns is the component its `TreeInfo` is about,
    // which `TreeHead::info` only returns once `prepare_tree` has set it.
    unsafe {
        ItemTreeVTable {
            visit_children_item: |tree, index, order, visitor| {
                let (object, head) = (object_of(tree), head_of::<G>(tree));
                let info = head.info();
                let dynamic = &mut |order, visitor: VRefMut<'_, ItemVisitorVTable>, index| {
                    visit_dynamic(info.dynamic, object, order, visitor, index)
                };
                let origin = head.base.origin();
                match info.collect_z {
                    Some(collect_z) if info.z_sorted.contains(&index) => {
                        crate::item_tree::visit_item_tree_z_sorted(
                            &origin,
                            info.nodes,
                            index,
                            order,
                            visitor,
                            dynamic,
                            &mut |push| collect_z(object, index, push),
                        )
                    }
                    _ => crate::item_tree::visit_item_tree(
                        &origin, info.nodes, index, order, visitor, dynamic,
                    ),
                }
            },
            get_item_ref: |tree, index| {
                let info = head_of::<G>(tree).info();
                let ItemTreeNode::Item { item_array_index, .. } = &info.nodes[index as usize]
                else {
                    panic!("get_item_ref called on dynamic tree")
                };
                item_ref(object_of(tree), &info.items[*item_array_index as usize])
            },
            get_subtree_range: |tree, index| {
                let info = head_of::<G>(tree).info();
                with_dynamic(info.dynamic, object_of(tree), index, |entry, object| {
                    let place = entry.offset.of(object);
                    match &entry.kind {
                        DynamicKind::Conditional(_) => {
                            let conditional = conditional(place);
                            conditional.track_instance_changes();
                            (0..conditional.len()).into()
                        }
                        DynamicKind::Repeater(info) => (info.range)(place),
                        DynamicKind::Custom(custom) => (custom.range)(object),
                        DynamicKind::Component(_) => unreachable!(),
                    }
                })
            },
            get_subtree: |tree, index, subindex, result| {
                let info = head_of::<G>(tree).info();
                with_dynamic(info.dynamic, object_of(tree), index, |entry, object| {
                    let place = entry.offset.of(object);
                    let instance = match &entry.kind {
                        DynamicKind::Conditional(_) => conditional(place).dyn_instance_at(subindex),
                        DynamicKind::Repeater(info) => (info.instance)(place, subindex),
                        DynamicKind::Custom(custom) => {
                            (custom.instance)(object, subindex).upgrade()
                        }
                        DynamicKind::Component(_) => unreachable!(),
                    };
                    if let Some(instance) = instance {
                        *result = VRc::downgrade(&instance);
                    }
                })
            },
            get_item_tree: |tree| head_of::<G>(tree).info().nodes.into(),
            parent_node: |tree, result| {
                let head = head_of::<G>(tree);
                let node = head.info().parent_node;
                let Some(parent) = head.link.parent.get().and_then(|p| p.upgrade::<()>()) else {
                    return;
                };
                *result = match node {
                    ParentNode::None => return,
                    // TODO: store popup index in ctx and set it here instead of 0?
                    ParentNode::Root => ItemRc::new_root(parent.tree.clone()),
                    ParentNode::Repeater(index) => {
                        // Safety: every component starts with its `ComponentBase`
                        let base = component::<ComponentBase<G>>(parent.object);
                        let first = base.tree_index_of_first_child.get();
                        ItemRc::new(parent.tree.clone(), first + index - 1)
                    }
                }
                .downgrade();
            },
            embed_component: |tree, _parent, _index| {
                if head_of::<G>(tree).link.parent.get().is_some() {
                    todo!("Components written in Rust can not get embedded yet.")
                }
                false
            },
            subtree_index: |tree| match head_of::<G>(tree).info().subtree_index {
                Some(offset) => get_field(component::<Property<i32>>(offset.of(object_of(tree)))) as usize,
                None => usize::MAX,
            },
            layout_info: |tree, orientation| {
                (head_of::<G>(tree).info().layout_info)(object_of(tree), orientation)
            },
            ensure_instantiated: |tree| {
                ensure_dynamic(head_of::<G>(tree).info().dynamic, object_of(tree))
            },
            item_geometry: |tree, index| {
                (head_of::<G>(tree).info().item_geometry)(object_of(tree), index)
            },
            accessible_role: |tree, index| match &head_of::<G>(tree).info().accessibility {
                Some(a) => (a.role)(object_of(tree), index),
                None => AccessibleRole::default(),
            },
            accessible_string_property: |tree, index, what, result| match &head_of::<G>(tree)
                .info()
                .accessibility
            {
                Some(a) => (a.string_property)(object_of(tree), index, what, result),
                None => false,
            },
            accessibility_action: |tree, index, action| {
                if let Some(a) = &head_of::<G>(tree).info().accessibility {
                    (a.action)(object_of(tree), index, action)
                }
            },
            supported_accessibility_actions: |tree, index| match &head_of::<G>(tree)
                .info()
                .accessibility
            {
                Some(a) => (a.supported_actions)(object_of(tree), index),
                None => Default::default(),
            },
            item_element_infos: |tree, index, result| {
                let Some(debug_info) = &head_of::<G>(tree).info().debug_info else { return false };
                *result = debug_info
                    .element_infos
                    .and_then(|infos| infos(object_of(tree), index))
                    .unwrap_or_default();
                true
            },
            element_testable_properties: |tree, index, result| {
                let Some(debug_info) = &head_of::<G>(tree).info().debug_info else { return false };
                *result = debug_info
                    .testable_properties
                    .and_then(|properties| properties(object_of(tree), index))
                    .unwrap_or_default();
                true
            },
            element_testable_property_value: |tree, index, name, result| {
                let value = head_of::<G>(tree).info().debug_info.as_ref().and_then(|debug_info| {
                    let name = core::str::from_utf8(name.as_slice()).ok()?;
                    debug_info.testable_property_value?(object_of(tree), index, name)
                });
                let Some(value) = value else { return false };
                *result = value;
                true
            },
            window_adapter: |tree, do_create, result| {
                let globals = head_of::<G>(tree).base.globals();
                *result = if do_create {
                    globals.create_window_adapter()
                } else {
                    globals.existing_window_adapter()
                };
            },
            slint_context: |tree, result| {
                *result = Some(head_of::<G>(tree).base.globals().slint_context().clone());
            },
            drop_in_place: |tree| {
                let tree = tree.into_ref();
                // Safety: an item tree is pinned in its `VRc`
                let tree = Pin::new_unchecked(tree);
                let head = head_of::<G>(tree);
                let (object, info) = (object_of(tree), head.info());
                if let Some(window_adapter) = head.base.globals().existing_window_adapter() {
                    let items = || info.items.iter().map(|item| item_ref(object, item));
                    crate::item_tree::unregister_items(
                        Pin::into_inner_unchecked(tree),
                        &mut items(),
                        &mut items(),
                        &mut items(),
                        &window_adapter,
                    );
                }
                // Safety: this is the one call for the object, and `info` is about its type
                (info.drop)(object as *mut ());
                info.layout.into()
            },
            dealloc: |_, object, layout| {
                // Safety: it was allocated by the `VRc` with this layout
                vtable::internal::dealloc(object, layout.try_into().unwrap())
            },
        }
    }
}

/// # Safety
/// `item` must be from the [`TreeInfo`] of the live, pinned component at `object`.
unsafe fn item_ref<'a>(object: Object, item: &ItemPlace) -> Pin<ItemRef<'a>> {
    // Safety: the item is at that offset of the component, and is what the virtual table is for
    unsafe {
        let place = item.offset.of(object) as *mut u8;
        Pin::new_unchecked(VRef::from_raw(
            NonNull::from(item.vtable),
            NonNull::new_unchecked(place),
        ))
    }
}

/// A function of a component, for as long as the component exists.
///
/// Invariant: the function is sound to call with the address of the component while it is alive.
struct WeakFn<F> {
    component: WeakComponent,
    function: F,
}

impl<F: Copy> WeakFn<F> {
    /// # Safety
    /// See the invariant of the type.
    unsafe fn new(this: This, function: F) -> Self {
        WeakFn { component: this.downgrade(), function }
    }

    /// Calls `call` with the function and the component, which `call` may use until it returns.
    #[inline]
    fn with<R>(&self, call: impl FnOnce(F, Object) -> R) -> Option<R> {
        let _tree = self.component.tree.upgrade()?;
        Some(call(self.function, self.component.object))
    }
}

/// Binds `property` to `binding`, or to the default once the component is gone.
///
/// # Safety
/// `binding` must be sound to call with the address of the component `this`, while that is alive.
pub unsafe fn bind<T: Clone + Default + 'static>(
    property: &Property<T>,
    this: This,
    binding: unsafe fn(Object) -> T,
) {
    // Safety: by the contract of this function
    let binding = unsafe { WeakFn::new(this, binding) };
    // Safety: `with` calls it with the component while that is alive
    property.set_binding(move || binding.with(|f, object| unsafe { f(object) }).unwrap_or_default())
}

/// Like [`bind`], with an animation of the changes.
///
/// # Safety
/// As for [`bind`], for both functions.
pub unsafe fn bind_animated<T: Clone + crate::properties::InterpolatedPropertyValue + 'static>(
    property: &Property<T>,
    this: This,
    binding: unsafe fn(Object) -> T,
    animation: unsafe fn(Object) -> (PropertyAnimation, Option<crate::animations::Instant>),
) {
    // Safety: by the contract of this function
    let (binding, animation) =
        unsafe { (WeakFn::new(this, binding), WeakFn::new(this, animation)) };
    // Safety: `with` calls them with the component while that is alive
    property.set_animated_binding(
        move || {
            binding
                .with(|f, object| unsafe { f(object) })
                .expect("binding evaluated on dropped component")
        },
        move || {
            animation
                .with(|f, object| unsafe { f(object) })
                .expect("binding evaluated on dropped component")
        },
    )
}

/// Like [`bind`], for the current state.
///
/// # Safety
/// As for [`bind`]. For `property`, see [`pin_field`].
pub unsafe fn bind_state(
    property: &Property<crate::properties::StateInfo>,
    this: This,
    binding: unsafe fn(Object) -> i32,
) {
    // Safety: by the contract of this function
    let (property, binding) = unsafe { (pin_field(property), WeakFn::new(this, binding)) };
    // Safety: `with` calls it with the component while that is alive
    crate::properties::set_state_binding(property, move || {
        binding
            .with(|f, object| unsafe { f(object) })
            .expect("binding evaluated on dropped component")
    })
}

/// Has `callback` call `handler`.
///
/// # Safety
/// As for [`bind`].
pub unsafe fn handle<Arg: ?Sized + 'static, Ret: Default + 'static>(
    callback: &Callback<Arg, Ret>,
    this: This,
    handler: unsafe fn(Object, &Arg) -> Ret,
) {
    // Safety: by the contract of this function
    let handler = unsafe { WeakFn::new(this, handler) };
    // Safety: `with` calls it with the component while that is alive
    callback.set_handler(move |arg| {
        handler
            .with(|f, object| unsafe { f(object, arg) })
            .expect("callback invoked on a dropped component")
    })
}

/// Has `tracker` call `notify` when what `eval` returns changes.
///
/// # Safety
/// As for [`bind`], for both functions.
pub unsafe fn track_change<T: Default + PartialEq + 'static>(
    tracker: &crate::properties::ChangeTracker,
    this: This,
    eval: unsafe fn(Object) -> T,
    notify: unsafe fn(Object, &T),
) {
    // Safety: by the contract of this function
    let functions = unsafe { WeakFn::new(this, (eval, notify)) };
    // Safety: `with` calls them with the component while that is alive
    tracker.init(
        functions,
        |weak| {
            weak.with(|(eval, _), object| unsafe { eval(object) })
                .expect("change tracker on dropped component")
        },
        |weak, value| {
            weak.with(|(_, notify), object| unsafe { notify(object, value) })
                .expect("change tracker on dropped component")
        },
    )
}

/// Binds `property` to the one of the same type at `offsets[index]` in the component itself, or in
/// its [`ancestor`] if `level` is not 0.
///
/// # Safety
/// There must be a `Property<T>` at that offset of that component. For `level`, see [`ancestor`]:
/// if it is not 0, the component itself must be an item tree generated for `G`.
pub unsafe fn forward<T: Clone + Default + 'static, G: 'static>(
    property: &Property<T>,
    this: This,
    level: u32,
    offsets: &'static [BoundField],
    index: usize,
) {
    let component = this.downgrade();
    let offset = &offsets[index];
    // Safety: by the contract of this function, and `source` keeps the property alive
    property.set_binding(move || unsafe {
        let Some(source) = self_or_ancestor::<G>(&component, level) else { return T::default() };
        get_field(property_at(&source, offset))
    })
}

/// Binds `property` to the one at `index` of what the layout at `offsets[field]` computed. Where
/// that is, `level` tells as for [`forward`].
///
/// # Safety
/// As for [`forward`], for a `Property<SharedVector<Coord>>`.
pub unsafe fn bind_cache<G: 'static>(
    property: &Property<LogicalLength>,
    this: This,
    level: u32,
    offsets: &'static [BoundField],
    field: usize,
    index: usize,
) {
    let component = this.downgrade();
    let offset = &offsets[field];
    // Safety: by the contract of this function, and `source` keeps the property alive
    property.set_binding(move || unsafe {
        let Some(source) = self_or_ancestor::<G>(&component, level) else {
            return Default::default();
        };
        LogicalLength::new(cache(property_at(&source, offset), index))
    })
}

/// Binds `property` to `source`.
///
/// # Safety
/// `source` must be in a global of the component: the component keeps its globals, so `source` is
/// there, and pinned, for as long as the component is.
pub unsafe fn bind_global<T: Clone + Default + 'static>(
    property: &Property<T>,
    this: This,
    source: &Property<T>,
) {
    // Safety: by the contract of this function
    unsafe { bind_converted(property, this, source, |value| value) }
}

/// Like [`bind_global`], for the brush of a color.
///
/// # Safety
/// See [`bind_global`].
pub unsafe fn bind_brush(
    property: &Property<crate::Brush>,
    this: This,
    source: &Property<crate::Color>,
) {
    // Safety: by the contract of this function
    unsafe { bind_converted(property, this, source, crate::Brush::SolidColor) }
}

/// # Safety
/// See [`bind_global`].
unsafe fn bind_converted<S: Clone + 'static, T: Clone + Default + 'static>(
    property: &Property<T>,
    this: This,
    source: &Property<S>,
    convert: fn(S) -> T,
) {
    let component = this.downgrade();
    let source = source as *const Property<S>;
    property.set_binding(move || {
        let Some(_tree) = component.tree.upgrade() else { return T::default() };
        // Safety: the component is alive, and so is `source`
        convert(unsafe { get_field(&*source) })
    })
}

/// The start of the item tree `component` is the root of.
///
/// # Safety
/// `component` must be a [`GeneratedTree`] for `G`, and not a component within one.
unsafe fn head_of_root<G>(component: &StrongComponent) -> &TreeHead<G> {
    debug_assert_eq!(component.object, root_object(&component.tree), "not an item tree");
    // Safety: a `GeneratedTree` starts with a `TreeHead`, and `component` keeps it alive
    unsafe { self::component(component.object) }
}

/// The component `level` levels up from the one with this `link`, unless it is gone.
///
/// # Safety
/// The `level - 1` components in between must be item trees of their own, generated for `G`. Only
/// the last one may be a component within an item tree.
unsafe fn ancestor<G>(link: &TreeLink<G>, level: u32) -> Option<StrongComponent> {
    // Safety: any component is a `()`
    let mut parent = unsafe { link.parent().upgrade::<()>() }?;
    for _ in 1..level {
        // Safety: by the contract of this function. Any component is a `()`.
        parent = unsafe { head_of_root::<G>(&parent).link.parent().upgrade::<()>() }?;
    }
    Some(parent)
}

/// `component` for `level` 0 and its [`ancestor`] for any other, unless it is gone.
///
/// # Safety
/// See [`ancestor`]. If `level` is not 0, `component` must be such an item tree too.
unsafe fn self_or_ancestor<G: 'static>(
    component: &WeakComponent,
    level: u32,
) -> Option<StrongComponent> {
    // Safety: any component is a `()`
    let component = unsafe { component.upgrade::<()>() }?;
    if level == 0 {
        return Some(component);
    }
    // Safety: by the contract of this function
    unsafe { ancestor(&head_of_root::<G>(&component).link, level) }
}

/// The value of the property of an [`ancestor`] at `offsets[index]`. The default once that is gone.
///
/// # Safety
/// There must be a `Property<T>` at that offset of that component. For `level`, see [`ancestor`].
#[doc(hidden)]
pub unsafe fn parent_field<T: Clone + Default + 'static, G>(
    link: &TreeLink<G>,
    level: u32,
    offsets: &'static [BoundField],
    index: usize,
) -> T {
    // Safety: by the contract of this function, and `parent` keeps the property alive
    unsafe {
        match ancestor(link, level) {
            Some(parent) => get_field(property_at(&parent, &offsets[index])),
            None => T::default(),
        }
    }
}

/// # Safety
/// `field` must identify a `Property<T>` in the component `source`.
unsafe fn property_at<'a, T: 'static>(source: &'a StrongComponent, field: &BoundField) -> &'a Property<T> {
    debug_assert_eq!(source.owner, field.owner, "wrong ancestor for a property");
    debug_assert_eq!(ComponentTag::of::<T>(), field.value, "wrong property type");
    // Safety: the contract identifies the field, and the strong reference keeps it alive.
    unsafe { component(field.offset.of(source.object)) }
}

/// [`length`] for a property of an [`ancestor`]
///
/// # Safety
/// As for [`parent_field`], for a `Property<LogicalLength>`.
#[doc(hidden)]
pub unsafe fn parent_length<G>(
    link: &TreeLink<G>,
    level: u32,
    offsets: &'static [BoundField],
    index: usize,
) -> Coord {
    // Safety: by the contract of this function
    unsafe { parent_field::<LogicalLength, G>(link, level, offsets, index) }.get()
}

/// [`cache`] for a property of an [`ancestor`]
///
/// # Safety
/// As for [`parent_field`], for a `Property<SharedVector<Coord>>`.
#[doc(hidden)]
pub unsafe fn parent_cache<G>(
    link: &TreeLink<G>,
    level: u32,
    offsets: &'static [BoundField],
    field: usize,
    index: usize,
) -> Coord {
    // Safety: by the contract of this function, and `parent` keeps the property alive
    unsafe {
        match ancestor(link, level) {
            Some(parent) => cache(property_at(&parent, &offsets[field]), index),
            None => Coord::default(),
        }
    }
}

/// [`cache_of_repeated`] for a property of an [`ancestor`]
///
/// # Safety
/// See [`parent_cache`].
#[doc(hidden)]
pub unsafe fn parent_cache_of_repeated<G>(
    link: &TreeLink<G>,
    level: u32,
    offsets: &'static [BoundField],
    field: usize,
    index: usize,
    offset: usize,
) -> Coord {
    // Safety: by the contract of this function, and `parent` keeps the property alive
    unsafe {
        match ancestor(link, level) {
            Some(parent) => {
                cache_of_repeated(property_at(&parent, &offsets[field]), index, offset)
            }
            None => Coord::default(),
        }
    }
}
