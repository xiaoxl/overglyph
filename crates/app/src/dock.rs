//! The arrangement of tabs, splits and the sidebar. Only this file uses dockspace directly, so replacing it wouldn't
//! touch anything else.
//!
//! In the middle of the main window, the editing area is on the left and the preview area on the right. Each area has a
//! placeholder tab that is normally hidden, so the area keeps its place even when everything in it is closed, and
//! things reopen where they were. Tabs of different kinds can't be put together; dockspace's rules guarantee that.
//!
//! Editor and preview tabs can be taken out into separate system windows. When an area of the main window is empty, its
//! placeholder is shown while a tab is being dragged, so that it can be dragged back.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseToken, DockClassId, DockError, DockLayout, DockNode, DockPolicy, DockRoot,
    DockSide, DockSurface, DragSource, DropZone, EdgeDockSpec, ItemId, ItemPolicyRule, MAIN_ROOT, MAIN_SURFACE,
    PaneSizing, PhysicalRect, RootId, TabKey, ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar, h_flex};
use gpui_kit::*;
use gpui_kit_dockspace::skin::{DockChromeSkin, DockStyle, GpuiKitDockSkin, TabBarRenderContext, TabIndicatorScope};
use gpui_kit_dockspace::{DockPanelHandle, DockPanelView, DockSurfaceView, DockWorkspace, PopOutWindowCustomizer};
use i18n::{Msg, t};
use overglyph_core::project::Place;

pub use dockspace::{NodeId, SurfaceId as OutId};

/// A panel's ID, which is the ID of its entity.
pub type PanelId = EntityId;

/// Which kind a panel belongs to. Different kinds can't be put together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// The sidebar.
    Side,
    /// The editing area.
    Edit,
    /// The preview area.
    Preview,
    /// The bottom.
    Bottom,
}

/// An edge that can be collapsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// The sidebar.
    Left,
    /// Problems and terminal.
    Bottom,
}

/// The side on which to split off a new pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beside {
    /// On the right.
    Right,
    /// Below.
    Below,
}

/// A panel that can be put in a tab.
pub trait Panel: Render + Focusable {
    /// Which kind it belongs to.
    const ZONE: Zone;

    /// The name on the tab.
    fn title(&self) -> SharedString;

    /// If there is an icon, the tab shows only the icon and the name goes in the tooltip.
    fn icon(&self) -> Option<Icon> {
        None
    }

    /// The number next to the icon; 0 isn't shown.
    fn count(&self) -> usize {
        0
    }

    /// The tooltip when the mouse rests on the icon.
    fn tip(&self, _: &App) -> SharedString {
        self.title()
    }

    /// For panels that can be folded: whether it is folded. Such a panel has a group of its own, with a title row
    /// instead of a tab bar.
    fn folded(&self) -> Option<bool> {
        None
    }

    /// The user clicked the title to fold or unfold it.
    fn toggle_fold(&mut self, _: &mut Context<Self>) {}

    /// Small pale text after the name.
    fn note(&self) -> Option<&'static str> {
        None
    }

    /// Whether there is a close button.
    fn closable(&self) -> bool {
        true
    }

    /// Whether there is unsaved content.
    fn dirty(&self) -> bool {
        false
    }

    /// The user wants to close it. Returning `false` keeps it open for now; the panel handles it itself.
    fn on_close(&mut self, _: &mut Context<Self>) -> bool {
        true
    }

    /// Its tab came to the front, or was covered by another one.
    fn on_shown(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    /// A tab is being dragged, and the drop targets have to be drawn on top.
    fn on_dragged_over(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    /// It has been closed.
    fn on_closed(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}

/// What can be done with any kind of panel.
trait AnyPanel {
    fn on_shown(&self, shown: bool, window: &mut Window, cx: &mut App);
    fn on_dragged_over(&self, over: bool, window: &mut Window, cx: &mut App);
    fn on_closed(&self, window: &mut Window, cx: &mut App);
    fn folded(&self, cx: &App) -> Option<bool>;
    fn toggle_fold(&self, cx: &mut App);
    fn title(&self, cx: &App) -> SharedString;
}

struct Handle<P>(Entity<P>);

impl<P: Panel> AnyPanel for Handle<P> {
    fn on_shown(&self, shown: bool, window: &mut Window, cx: &mut App) {
        self.0.update(cx, |panel, cx| panel.on_shown(shown, window, cx));
    }

    fn on_dragged_over(&self, over: bool, window: &mut Window, cx: &mut App) {
        self.0.update(cx, |panel, cx| panel.on_dragged_over(over, window, cx));
    }

    fn on_closed(&self, window: &mut Window, cx: &mut App) {
        self.0.update(cx, |panel, cx| panel.on_closed(window, cx));
    }

    fn folded(&self, cx: &App) -> Option<bool> {
        self.0.read(cx).folded()
    }

    fn toggle_fold(&self, cx: &mut App) {
        self.0.update(cx, |panel, cx| panel.toggle_fold(cx));
    }

    fn title(&self, cx: &App) -> SharedString {
        self.0.read(cx).title()
    }
}

impl<P: Panel> DockPanelView for Handle<P> {
    fn view(&self) -> AnyView {
        self.0.clone().into()
    }

    fn title_text(&self, cx: &App) -> SharedString {
        self.0.read(cx).title()
    }

    fn title(&self, _: &Window, cx: &App) -> AnyElement {
        let panel = self.0.read(cx);
        if let Some(icon) = panel.icon() {
            // The number overlaps the top right corner of the icon, so that all tabs have the same width.
            let (count, size) = match panel.count() {
                0 => (None, 0.),
                count @ 1..=99 => (Some(count.to_string()), 9.),
                _ => (Some("99+".to_owned()), 8.),
            };
            let count = count.map(|count| {
                div().absolute().top_0().left(px(27.)).text_size(px(size)).line_height(px(10.)).child(count)
            });
            let icon = div().absolute().top(px(4.)).left(px(14.)).child(icon.small());
            return div().relative().w(px(44.)).h(px(22.)).child(icon).children(count).into_any_element();
        }
        let Some(note) = panel.note() else { return panel.title().into_any_element() };
        let note = div().text_xs().text_color(cx.theme().muted_foreground).child(note);
        h_flex().gap_1().child(panel.title()).child(note).into_any_element()
    }

    fn tab_tooltip(&self, cx: &App) -> Option<SharedString> {
        let panel = self.0.read(cx);
        panel.icon().map(|_| panel.tip(cx))
    }

    fn sizing(&self, cx: &App) -> PaneSizing {
        // When folded, only the title is left.
        let height = if self.0.read(cx).folded() == Some(true) { Some(0.) } else { None };
        height.and_then(|height| PaneSizing::builder().fixed_height(height).build().ok()).unwrap_or_default()
    }

    // Only a name is drawn while dragging; the real panel stays where it is and moves on release.
    fn render_drag_preview(&self, _: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let name = self.0.read(cx).title();
        Some(div().size_full().p_4().bg(cx.theme().background).child(name).into_any_element())
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.0.focus_handle(cx))
    }

    fn closable(&self, cx: &App) -> bool {
        self.0.read(cx).closable()
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.0.read(cx).dirty()
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn toolbar_buttons(&self, _: &mut Window, _: &mut App) -> Vec<AnyElement> {
        vec![]
    }

    fn popup_menu(&self, menu: PopupMenu, _: &Window, _: &App) -> PopupMenu {
        menu
    }

    fn on_close_request(&self, _: CloseToken, _: &mut Window, cx: &mut App) -> Option<CloseDecision> {
        let close = self.0.update(cx, |panel, cx| panel.on_close(cx));
        Some(if close { CloseDecision::Approve } else { CloseDecision::Veto })
    }
}

/// The content of a placeholder tab.
struct Home(Msg, FocusHandle);

impl Render for Home {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(cx.theme().muted)
    }
}

impl Focusable for Home {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.1.clone()
    }
}

impl Panel for Home {
    const ZONE: Zone = Zone::Preview;

    fn title(&self) -> SharedString {
        t(self.0).into()
    }

    fn closable(&self) -> bool {
        false
    }
}

/// A panel about to be added.
pub struct NewPanel {
    id: PanelId,
    zone: Zone,
    hooks: Rc<dyn AnyPanel>,
    handle: DockPanelHandle,
}

impl<P: Panel> From<&Entity<P>> for NewPanel {
    fn from(panel: &Entity<P>) -> Self {
        NewPanel {
            id: panel.entity_id(),
            zone: P::ZONE,
            hooks: Rc::new(Handle(panel.clone())),
            handle: DockPanelHandle::from_view(Arc::new(Handle(panel.clone()))),
        }
    }
}

struct Slot {
    zone: Zone,
    hooks: Rc<dyn AnyPanel>,
    shown: bool,
}

/// A group of tabs.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The ID.
    pub node: NodeId,
    /// Which area it belongs to.
    pub zone: Zone,
    /// Which taken-out window it is in; `None` in the main window.
    pub out: Option<OutId>,
    /// The panels in it, in order.
    pub panels: Vec<PanelId>,
    /// The one being shown.
    pub shown: Option<PanelId>,
}

/// The arrangement changed: something was opened, closed or dragged, or another tab was selected.
pub struct Changed;

/// All panels and where they are.
pub struct Dock {
    workspace: Entity<DockWorkspace>,
    surface: Entity<DockSurfaceView>,
    panels: HashMap<PanelId, Slot>,
    /// The placeholder tabs of the editing and preview areas.
    homes: [ItemId; 2],
    /// Which placeholder tabs are showing.
    homes_shown: [bool; 2],
    can_leave: Arc<AtomicBool>,
    version: u64,
    dragging: bool,
    /// The button after the bottom tabs.
    bottom_button: Option<BottomButton>,
    _subscription: Subscription,
}

type BottomButton = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

impl EventEmitter<Changed> for Dock {}

fn item(id: PanelId) -> ItemId {
    ItemId::new(id.as_non_zero_u64())
}

fn panel_id(item: ItemId) -> PanelId {
    item.get().into()
}

fn rule(zone: Zone) -> ItemPolicyRule {
    let (class, close) = match zone {
        Zone::Side => ("side", ClosePolicy::Disabled),
        Zone::Edit => ("edit", ClosePolicy::Confirm),
        Zone::Preview => ("preview", ClosePolicy::Confirm),
        Zone::Bottom => ("bottom", ClosePolicy::Confirm),
    };
    let out = matches!(zone, Zone::Edit | Zone::Preview);
    ItemPolicyRule {
        floatable: Some(out),
        // The sidebar and the bottom stay in place.
        draggable: Some(out),
        ..ItemPolicyRule::default().with_class(DockClassId::new(class)).with_close(close)
    }
}

/// Placeholder tabs always stay in the main window; this also keeps the whole group containing one from being dragged
/// away.
fn home_rule(zone: Zone) -> ItemPolicyRule {
    ItemPolicyRule { floatable: Some(false), draggable: Some(false), ..rule(zone).with_close(ClosePolicy::Disabled) }
}

/// The layout only holds panels we put there ourselves, so an error is a bug in our code; it isn't worth making the
/// user lose what they are writing.
fn check<T>(result: Result<T, DockError>) -> Option<T> {
    result.inspect_err(|e| debug_assert!(false, "{e}")).ok()
}

impl Dock {
    /// Two groups in the sidebar, one above the other, and one at the bottom; the middle is empty.
    pub fn new(
        side: [Vec<NewPanel>; 2],
        bottom: Vec<NewPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self, DockError> {
        let homes = [(); 2].map(|()| item(cx.new(|_| ()).entity_id()));
        let ids = |panels: &[NewPanel]| panels.iter().map(|panel| item(panel.id)).collect::<Vec<_>>();
        let left = DockNode::split(
            Axis::Vertical,
            [(DockNode::tabs(ids(&side[0])), 0.6), (DockNode::tabs(ids(&side[1])), 0.4)],
        )?;
        let root = |n: u64, node| Some(DockRoot::new(RootId::new(std::num::NonZeroU64::new(n)?), node));
        let edge = |side, n, node, size, open| {
            let spec = EdgeDockSpec::new(side, root(n, node)?, size).with_open(open).with_collapsed_strip(0.);
            Some(EdgeDockSpec { allow_mode_change: false, ..spec }.with_limits(80., None))
        };
        let center = DockNode::equal_split(Axis::Horizontal, homes.map(|home| DockNode::tabs([home])))?;
        let edges = [
            edge(DockSide::Left, 1001, left, 230., true),
            // Only opened when there are problems.
            edge(DockSide::Bottom, 1002, DockNode::tabs(ids(&bottom)), 180., false),
        ];
        let layout = DockLayout::new([DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, center))])?;
        let policy = DockPolicy::default()
            .with_enforce_class_affinity(true)
            .with_contained_floating(false)
            .with_item_rule(homes[0], home_rule(Zone::Edit))
            .with_item_rule(homes[1], home_rule(Zone::Preview));
        let policy = DockPolicy { allow_zoom: false, allow_multiview: true, ..policy };
        let workspace = DockWorkspace::new(layout, policy, cx)?;
        let (dock, main) = (cx.weak_entity(), window.window_handle());
        let can_leave = Arc::new(AtomicBool::new(false));
        workspace.update(cx, |w, cx| {
            w.set_skin(Skin { dock, can_leave: can_leave.clone() }, cx);
            for (home, text) in homes.into_iter().zip([Msg::DockHomeEdit, Msg::DockHomePreview]) {
                let content = cx.new(|cx| Home(text, cx.focus_handle()));
                w.register_panel_handle(home, NewPanel::from(&content).handle, cx);
                w.set_item_visibility(home, false, cx)?;
            }
            edges.into_iter().flatten().try_for_each(|edge| w.set_edge_dock(MAIN_SURFACE, edge, cx))
        })?;
        let mut dock = Dock {
            surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
            _subscription: cx.observe(&workspace, move |_, _, cx| look(cx.weak_entity(), main, true, cx)),
            workspace,
            panels: HashMap::new(),
            homes,
            homes_shown: [false; 2],
            can_leave,
            version: 0,
            dragging: false,
            bottom_button: None,
        };
        for panel in side.into_iter().flatten().chain(bottom) {
            dock.register(panel, cx);
        }
        Ok(dock)
    }

    /// What goes around the tabs in a taken-out window.
    pub fn set_frame(
        &mut self,
        frame: impl Fn(OutId, AnyView, &mut Window, &mut App) -> AnyView + 'static,
        cx: &mut Context<Self>,
    ) {
        let customizer = PopOutWindowCustomizer::default()
            .with_options(|_, options, _| {
                let ours = TitleBar::window_options();
                let title = options.titlebar.take().and_then(|bar| bar.title);
                options.titlebar = ours.titlebar.map(|bar| TitlebarOptions { title, ..bar });
                options.app_owns_titlebar_drag = ours.app_owns_titlebar_drag;
                options.window_min_size = Some(size(px(320.), px(240.)));
                Ok(())
            })
            .with_root(frame);
        self.workspace.update(cx, |w, _| w.set_pop_out_window_customizer(customizer));
    }

    /// Which button goes after the bottom tabs.
    pub fn set_bottom_button(&mut self, button: impl Fn(&mut Window, &mut App) -> AnyElement + 'static) {
        self.bottom_button = Some(Rc::new(button));
    }

    /// The main window is closed, so close all taken-out windows too.
    pub fn close_outs(&mut self, cx: &mut App) {
        self.workspace.update(cx, |w, cx| w.shutdown_pop_out_windows(cx));
    }

    /// The user wants to close this taken-out window. Returns whether it can close right away; if not, the panels in it
    /// are asked first, and the window goes away once they are all closed.
    pub fn ask_close_out(&mut self, out: OutId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.workspace.update(cx, |w, cx| w.request_close_surface(out, window, cx))
    }

    /// Puts all tabs of a taken-out window back in the main window.
    pub fn bring_back(&mut self, out: OutId, cx: &mut Context<Self>) {
        let groups: Vec<_> = self.groups(cx).into_iter().filter(|group| group.out == Some(out)).collect();
        for id in groups.iter().flat_map(|group| &group.panels).copied() {
            let Some(zone) = self.panels.get(&id).map(|slot| slot.zone) else { continue };
            let after = self.end_of(zone, cx);
            self.workspace.update(cx, |w, _| check(w.dockspace_mut().remove_item(item(id))));
            self.put(item(id), after, cx);
        }
        if let Some(shown) = groups.first().and_then(|group| group.shown) {
            self.select(shown, cx);
        }
    }

    /// Takes it out into a new window.
    pub fn take_out(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| {
            let Some(at) = w.dockspace().item_location(item(id)) else { return };
            check(w.pop_out_tab(at.node, TabKey::Item(item(id)), window, cx));
        });
    }

    /// Takes it out into a new window at its former place; if there is no screen there any more, it is moved to where
    /// it can be seen.
    pub fn take_out_to(
        &mut self,
        id: PanelId,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<OutId> {
        let place = place.and_then(placement);
        self.workspace.update(cx, |w, cx| {
            let at = w.dockspace().item_location(item(id))?;
            let key = TabKey::Item(item(id));
            if place.is_none() {
                return check(w.pop_out_tab(at.node, key, window, cx));
            }
            let title = w.panel(item(id)).map(|panel| panel.title_text(cx).to_string());
            let source = DragSource::Tab { tabs: at.node, key };
            let out = check(w.dockspace_mut().pop_out_with_placement(source, place, title));
            w.flush_effects(cx);
            out
        })
    }

    /// Where a taken-out window is on the screen.
    pub fn out_place(&self, out: OutId, cx: &App) -> Option<Place> {
        let place = self.workspace.read(cx).dockspace().surface_viewport_placement(out)?;
        let (from, rect) = (place.bounds.min(), place.bounds);
        Some(Place {
            bounds: [from.x(), from.y(), rect.width(), rect.height()].map(|n| n.round() as i32),
            scale: (place.scale_factor * 100.).round() as u32,
            logical: place.coordinate_space == ViewportCoordinateSpace::Logical,
            maximized: place.state == ViewportWindowState::Maximized,
        })
    }

    /// Which window the panel is in; `None` while the window isn't open yet.
    pub fn window_of(&self, id: PanelId, cx: &App) -> Option<AnyWindowHandle> {
        let w = self.workspace.read(cx);
        w.surface_window_handle(w.dockspace().item_location(item(id))?.surface)
    }

    /// If this area of the main window is empty and a tab of its kind is being dragged, shows the placeholder so that
    /// there is somewhere to drop it.
    fn show_homes(&mut self, cx: &mut Context<Self>) {
        let space = self.workspace.read(cx).dockspace();
        let dragged = space.active_drag_source().and_then(|source| space.items_in_drag_source(source).ok());
        let zone = dragged.and_then(|items| Some(self.panels.get(&panel_id(*items.first()?))?.zone));
        self.can_leave.store(matches!(zone, Some(Zone::Edit | Zone::Preview)), Ordering::Relaxed);
        for (i, home) in [Zone::Edit, Zone::Preview].into_iter().enumerate() {
            let show = zone == Some(home) && self.group_in(home, cx).is_none();
            if std::mem::replace(&mut self.homes_shown[i], show) != show {
                self.workspace.update(cx, |w, cx| check(w.set_item_visibility(self.homes[i], show, cx)));
            }
        }
    }

    fn register(&mut self, panel: NewPanel, cx: &mut Context<Self>) {
        let id = item(panel.id);
        self.workspace.update(cx, |w, cx| {
            let policy = w.dockspace().policy().clone().with_item_rule(id, rule(panel.zone));
            w.dockspace_mut().set_policy(policy);
            w.register_panel_handle(id, panel.handle, cx);
        });
        self.panels.insert(panel.id, Slot { zone: panel.zone, hooks: panel.hooks, shown: false });
    }

    /// Finds out which panels were closed and which came to the front, and tells them.
    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let space = workspace.read(cx).dockspace();
        let (dragging, version) = (space.is_dragging(), space.version());
        if std::mem::replace(&mut self.dragging, dragging) != dragging {
            for slot in self.panels.values() {
                slot.hooks.on_dragged_over(dragging, window, cx);
            }
            self.show_homes(cx);
        }
        let space = workspace.read(cx).dockspace();
        let version = space.version().max(version);
        if std::mem::replace(&mut self.version, version) == version {
            return;
        }
        let now: HashMap<_, _> =
            self.panels.keys().filter_map(|&id| Some((id, space.item_location(item(id))?.active))).collect();
        let gone: Vec<_> = self.panels.keys().filter(|id| !now.contains_key(id)).copied().collect();
        for id in gone {
            workspace.update(cx, |w, _| {
                w.unregister_panel(item(id));
                w.dockspace_mut().policy_mut().item_rules.remove(&item(id));
            });
            if let Some(slot) = self.panels.remove(&id) {
                slot.hooks.on_closed(window, cx);
            }
        }
        // Hide the old ones first, then show the new ones.
        for shown in [false, true] {
            for (id, slot) in &mut self.panels {
                if now.get(id) == Some(&shown) && slot.shown != shown {
                    slot.shown = shown;
                    slot.hooks.on_shown(shown, window, cx);
                }
            }
        }
        cx.emit(Changed);
        cx.notify();
    }

    /// The tab groups in the middle of the main window, left to right and top to bottom, followed by those in taken-out
    /// windows.
    pub fn groups(&self, cx: &App) -> Vec<Group> {
        let space = self.workspace.read(cx).dockspace();
        let mut found: Vec<Group> = vec![];
        let outs = space.surfaces().into_iter().filter(|surface| *surface != MAIN_SURFACE);
        let roots = [MAIN_SURFACE].into_iter().chain(outs).filter_map(|surface| space.main_root(surface));
        for id in roots.flat_map(|root| space.items_in_root(root)) {
            let (Some(slot), Some(at)) = (self.panels.get(&panel_id(id)), space.item_location(id)) else { continue };
            if found.last().is_none_or(|group| group.node != at.node) {
                let out = (at.surface != MAIN_SURFACE).then_some(at.surface);
                found.push(Group { node: at.node, zone: slot.zone, out, panels: vec![], shown: None });
            }
            if let Some(group) = found.last_mut() {
                group.panels.push(panel_id(id));
                group.shown = group.shown.or(at.active.then_some(panel_id(id)));
            }
        }
        found
    }

    /// The group the panel is in.
    pub fn group_of(&self, id: PanelId, cx: &App) -> Option<Group> {
        self.groups(cx).into_iter().find(|group| group.panels.contains(&id))
    }

    /// The group in this area of the main window where a new tab should go.
    pub fn group_in(&self, zone: Zone, cx: &App) -> Option<Group> {
        let mut groups = self.groups(cx).into_iter().filter(|group| group.zone == zone && group.out.is_none());
        // The preview is on the far right, so the editing area wants the last group.
        if zone == Zone::Edit { groups.next_back() } else { groups.next() }
    }

    /// The last tab in this area of the main window, or the placeholder if there are none.
    fn end_of(&self, zone: Zone, cx: &App) -> ItemId {
        if zone == Zone::Bottom {
            let space = self.workspace.read(cx).dockspace();
            let bottom = self.panels.iter().filter(|(_, slot)| slot.zone == zone).map(|(id, _)| item(*id));
            let last = bottom.max_by_key(|id| space.item_location(*id).map(|at| at.tab_index));
            return last.unwrap_or(self.homes[0]);
        }
        let last = self.group_in(zone, cx).and_then(|group| group.panels.last().copied());
        last.map_or(self.homes[usize::from(zone == Zone::Preview)], item)
    }

    /// Adds a new panel to the main window and switches to it. `after` is the panel to put it behind; if it isn't given
    /// or is in another window, the new panel goes at the end of its area.
    pub fn add(&mut self, panel: impl Into<NewPanel>, after: Option<PanelId>, cx: &mut Context<Self>) {
        let panel = panel.into();
        let (id, zone) = (panel.id, panel.zone);
        let after = after.filter(|&id| self.group_of(id, cx).is_some_and(|group| group.out.is_none()));
        let after = after.map_or_else(|| self.end_of(zone, cx), item);
        self.register(panel, cx);
        self.put(item(id), after, cx);
        self.select(id, cx);
    }

    fn put(&self, id: ItemId, after: ItemId, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| {
            let Some(at) = w.dockspace().item_location(after) else { return };
            check(w.add_item(id, at.node, DropZone::Center, at.tab_index.map(|n| n + 1), cx));
        });
    }

    /// Switches to this panel and opens its edge if collapsed; the focus doesn't change.
    pub fn select(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| {
            if w.dockspace().item_location(item(id)).is_none() {
                return;
            }
            check(w.dockspace_mut().activate_item(item(id)));
            // Don't let it take the focus.
            w.dockspace_mut().drain_effects();
            w.flush_effects(cx);
        });
    }

    /// Switches to this panel and moves the focus there within its window; this doesn't bring the window to the front.
    pub fn focus(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        self.select(id, cx);
        let focus = self.workspace.read(cx).panel(item(id)).and_then(|panel| panel.focus_handle(cx));
        let (Some(focus), Some(place)) = (focus, self.window_of(id, cx)) else { return };
        if place.window_id() == window.window_handle().window_id() {
            focus.focus(window, cx);
        } else {
            // That window may be busy handling something; wait.
            cx.defer(move |cx| {
                let _ = place.update(cx, |_, window, cx| focus.focus(window, cx));
            });
        }
    }

    /// The panel being shown in a taken-out window, and its name.
    pub fn shown_in(&self, out: OutId, cx: &App) -> Option<(PanelId, SharedString)> {
        let id = self.groups(cx).into_iter().find(|group| group.out == Some(out))?.shown?;
        Some((id, self.workspace.read(cx).panel(item(id))?.title_text(cx)))
    }

    /// The panel is visible: its tab is in front and its edge isn't collapsed.
    pub fn is_shown(&self, id: PanelId, cx: &App) -> bool {
        let active = self.workspace.read(cx).dockspace().item_location(item(id)).is_some_and(|at| at.active);
        let open = |zone| match zone {
            Zone::Side => self.is_open(Edge::Left, cx),
            Zone::Bottom => self.is_open(Edge::Bottom, cx),
            _ => true,
        };
        active && self.panels.get(&id).is_some_and(|slot| open(slot.zone))
    }

    /// Closes a panel without asking.
    pub fn remove(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| check(w.remove_item(item(id), cx)));
    }

    /// Moves it behind another panel and switches to it.
    pub fn move_after(&mut self, id: PanelId, after: PanelId, cx: &mut Context<Self>) {
        if id == after {
            return;
        }
        // There is no ready-made call for this; take it out and put it back. The state in between is never drawn.
        self.workspace.update(cx, |w, _| check(w.dockspace_mut().remove_item(item(id))));
        self.put(item(id), item(after), cx);
        self.select(id, cx);
    }

    /// Splits it off from its group into a pane of its own. Does nothing if it is alone in its group.
    pub fn split(&mut self, id: PanelId, beside: Beside, cx: &mut Context<Self>) {
        let Some(group) = self.group_of(id, cx).filter(|group| group.panels.len() > 1) else { return };
        let zone = match beside {
            Beside::Right => DropZone::Right,
            Beside::Below => DropZone::Bottom,
        };
        self.workspace.update(cx, |w, cx| {
            check(w.dockspace_mut().split_tab(group.node, TabKey::Item(item(id)), zone));
            // Don't let it take the focus.
            w.dockspace_mut().drain_effects();
            w.flush_effects(cx);
        });
    }

    /// Whether this edge is open.
    pub fn is_open(&self, edge: Edge, cx: &App) -> bool {
        self.workspace.read(cx).dockspace().is_edge_dock_open(MAIN_SURFACE, side(edge))
    }

    /// Opens or collapses this edge.
    pub fn set_open(&mut self, edge: Edge, open: bool, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| check(w.set_edge_dock_open(MAIN_SURFACE, side(edge), open, cx)));
    }

    /// A section was folded or unfolded; lays everything out again.
    pub fn folds_changed(&mut self, cx: &mut Context<Self>) {
        self.workspace.update(cx, |_, cx| cx.notify());
    }

    /// The title of a section that can be folded.
    fn section_title(dock: &Entity<Self>, id: PanelId, cx: &App) -> Option<AnyElement> {
        let hooks = dock.read(cx).panels.get(&id)?.hooks.clone();
        let icon = if hooks.folded(cx)? { IconName::ChevronRight } else { IconName::ChevronDown };
        let (title, dock) = (hooks.title(cx), dock.clone());
        let row =
            h_flex().id("section-title").size_full().gap_1p5().px_2().border_t_1().border_color(cx.theme().border);
        let row =
            row.text_sm().font_weight(FontWeight::SEMIBOLD).cursor_pointer().hover(|s| s.bg(cx.theme().list_hover));
        let row = row.child(Icon::new(icon).xsmall()).child(title).on_click(move |_, _, cx| {
            hooks.toggle_fold(cx);
            dock.update(cx, |dock, cx| dock.folds_changed(cx));
        });
        Some(row.into_any_element())
    }

    /// Where the tab is in the window; only known once it has been drawn.
    pub fn tab_bounds(&self, id: PanelId, cx: &App) -> Option<Bounds<Pixels>> {
        let w = self.workspace.read(cx);
        let at = w.dockspace().item_location(item(id))?;
        w.measured_tab_bounds(at.surface, at.node, TabKey::Item(item(id)))
    }
}

fn placement(place: Place) -> Option<ViewportPlacement> {
    let [x, y, width, height] = place.bounds.map(f64::from);
    let bounds = PhysicalRect::new(x, y, width, height).ok()?;
    let space = if place.logical { ViewportCoordinateSpace::Logical } else { ViewportCoordinateSpace::Physical };
    let state = if place.maximized { ViewportWindowState::Maximized } else { ViewportWindowState::Normal };
    ViewportPlacement::new(bounds, space, f64::from(place.scale) / 100., state).ok()
}

/// Checks what changed in the arrangement. While a web page is being created the main window is busy; notifications
/// that arrive then must not be lost, so it checks again a little later.
fn look(dock: WeakEntity<Dock>, main: AnyWindowHandle, again: bool, cx: &mut App) {
    cx.defer(move |cx| {
        let done = main.update(cx, |_, window, cx| dock.update(cx, |dock, cx| dock.changed(window, cx)));
        if done.is_err() && again {
            cx.spawn(async move |cx| cx.update(|cx| look(dock, main, false, cx))).detach();
        }
    });
}

fn side(edge: Edge) -> DockSide {
    match edge {
        Edge::Left => DockSide::Left,
        Edge::Bottom => DockSide::Bottom,
    }
}

impl Render for Dock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.surface.clone()
    }
}

/// The look and the text of the tab bar. Fetched again on every draw, so changing the language or colors needs no extra
/// notification.
struct Skin {
    dock: WeakEntity<Dock>,
    /// Whether the tab being dragged can be taken out into a new window.
    can_leave: Arc<AtomicBool>,
}

impl DockChromeSkin for Skin {
    fn resolve_style(&self, cx: &App) -> DockStyle {
        let mut style = DockStyle::from_kit_theme(cx.theme());
        style.metrics.show_default_actions_menu = false;
        style.metrics.tab_indicator_scope = TabIndicatorScope::ActiveTab;
        let labels = &mut style.labels;
        let outside = if self.can_leave.load(Ordering::Relaxed) { Msg::DockTakeOut } else { Msg::DockNotHere };
        for (label, msg) in [
            (&mut labels.close_tab, Msg::CommandCloseTab),
            (&mut labels.close_all_tabs, Msg::DockCloseAll),
            (&mut labels.close_other_tabs, Msg::DockCloseOthers),
            (&mut labels.close_tabs_to_right, Msg::DockCloseRight),
            (&mut labels.split_right, Msg::CommandSplitRight),
            (&mut labels.split_down, Msg::CommandSplitDown),
            (&mut labels.list_tabs, Msg::DockListTabs),
            (&mut labels.collapse_dock, Msg::DockCollapse),
            (&mut labels.drop_not_allowed, Msg::DockNotHere),
            (&mut labels.outside_workspace, outside),
            (&mut labels.dock_hint, Msg::DockHere),
            (&mut labels.pop_out_to_os_window, Msg::DockTakeOut),
            (&mut labels.provisional_ghost_hint, Msg::DockTakeOut),
            (&mut labels.dragging_out, Msg::DockTakeOut),
            (&mut labels.another_window, Msg::DockOtherWindow),
        ] {
            *label = t(msg).into();
        }
        style
    }

    /// The sidebar is narrow and has few tabs, so it gets no buttons.
    fn render_tab_bar(&self, ctx: TabBarRenderContext<'_>, window: &mut Window, cx: &mut App) -> AnyElement {
        if let Some(TabKey::Item(shown)) = ctx.tabs.selected
            && let Some(dock) = self.dock.upgrade()
            && let Some(title) = Dock::section_title(&dock, panel_id(shown), cx)
        {
            return title;
        }
        let mut style = self.resolve_style(cx);
        let edge = ctx.collapsible_edge_dock.map(|(side, _)| side);
        let side = edge == Some(DockSide::Left);
        style.metrics.show_tab_list_button = !side;
        let collapsible_edge_dock = ctx.collapsible_edge_dock.filter(|_| !side);
        // Its built-in "put back" doesn't know about our placeholder tabs; use our own.
        let ctx = TabBarRenderContext { collapsible_edge_dock, can_dock_surface_back: false, ..ctx };
        let mut skin = GpuiKitDockSkin::default().with_style(style);
        if edge == Some(DockSide::Bottom) {
            let dock = self.dock.clone();
            skin = skin.with_tab_bar_trailing(move |_, window, cx| {
                let button = dock.upgrade()?.read(cx).bottom_button.clone()?;
                Some(button(window, cx))
            });
        }
        if ctx.surface != MAIN_SURFACE {
            let (dock, out) = (self.dock.clone(), ctx.surface);
            skin = skin.with_tab_bar_trailing(move |_, _, _| {
                let dock = dock.clone();
                let button = Button::new("bring-back").ghost().xsmall().icon(IconName::PanelLeft);
                let button = button.tooltip(t(Msg::DockBringBack)).on_click(move |_, _, cx| {
                    let _ = dock.update(cx, |dock, cx| dock.bring_back(out, cx));
                });
                Some(button.into_any_element())
            });
        }
        skin.render_tab_bar(ctx, window, cx)
    }
}
