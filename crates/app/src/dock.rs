//! 标签、分栏和侧栏的摆放。只有这个文件直接用 dockspace，换掉它时不用改别处。
//!
//! 主窗口中间左边是编辑区，右边是预览区。每一区里有一个平时隐藏的占位标签，所以关光了也还有位置，
//! 再打开时回到原处。不同类的标签不能放在一起，由 dockspace 的规则保证。
//!
//! 编辑和预览的标签可以拆成另外的系统窗口。主窗口的某一区空了的时候，拖动标签时露出占位，好拖回来。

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

/// 面板的编号，就是它的实体的编号。
pub type PanelId = EntityId;

/// 面板属于哪一类。不同类的不能放在一起。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// 侧栏。
    Side,
    /// 编辑区。
    Edit,
    /// 预览区。
    Preview,
    /// 底部。
    Bottom,
}

/// 可以收起来的一边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// 侧栏。
    Left,
    /// 问题和终端。
    Bottom,
}

/// 从哪一边分出一栏。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beside {
    /// 右边。
    Right,
    /// 下边。
    Below,
}

/// 能放进标签的面板。
pub trait Panel: Render + Focusable {
    /// 属于哪一类。
    const ZONE: Zone;

    /// 标签上的名字。
    fn title(&self) -> SharedString;

    /// 有图标的，标签上只画图标，名字在提示里。
    fn icon(&self) -> Option<Icon> {
        None
    }

    /// 图标旁边的数字；0 不显示。
    fn count(&self) -> usize {
        0
    }

    /// 鼠标停在图标上的提示。
    fn tip(&self, _: &App) -> SharedString {
        self.title()
    }

    /// 可以收起来的，收起来了没有。它独占一组，标签栏换成一行标题。
    fn folded(&self) -> Option<bool> {
        None
    }

    /// 用户点了标题，收起或展开。
    fn toggle_fold(&mut self, _: &mut Context<Self>) {}

    /// 名字后面淡色的小字。
    fn note(&self) -> Option<&'static str> {
        None
    }

    /// 有没有关闭按钮。
    fn closable(&self) -> bool {
        true
    }

    /// 有没有没保存的内容。
    fn dirty(&self) -> bool {
        false
    }

    /// 用户要关掉它。返回 `false` 是先不关，由面板自己处理。
    fn on_close(&mut self, _: &mut Context<Self>) -> bool {
        true
    }

    /// 它的标签换到前面了，或者被别的标签挡住了。
    fn on_shown(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    /// 正在拖动标签，上面要画能放在哪里。
    fn on_dragged_over(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    /// 已经关掉了。
    fn on_closed(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}

/// 不管是哪种面板都能做的事。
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
            // 数字叠在图标右上角，几个标签一样宽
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
        // 收起来只剩标题
        let height = if self.0.read(cx).folded() == Some(true) { Some(0.) } else { None };
        height.and_then(|height| PaneSizing::builder().fixed_height(height).build().ok()).unwrap_or_default()
    }

    // 拖动时只画一个名字，真的面板留在原处，松手才搬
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

/// 占位标签的内容。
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

/// 准备放进来的面板。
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

/// 一组标签。
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// 编号。
    pub node: NodeId,
    /// 哪一区的。
    pub zone: Zone,
    /// 在哪个拆出来的窗口里；在主窗口里是 `None`。
    pub out: Option<OutId>,
    /// 里面的面板，按顺序。
    pub panels: Vec<PanelId>,
    /// 现在显示的那个。
    pub shown: Option<PanelId>,
}

/// 摆放有变化：打开、关掉、拖动或者换了标签。
pub struct Changed;

/// 所有的面板，和它们的位置。
pub struct Dock {
    workspace: Entity<DockWorkspace>,
    surface: Entity<DockSurfaceView>,
    panels: HashMap<PanelId, Slot>,
    /// 编辑区和预览区的占位标签。
    homes: [ItemId; 2],
    /// 哪个占位标签正露出来。
    homes_shown: [bool; 2],
    can_leave: Arc<AtomicBool>,
    version: u64,
    dragging: bool,
    /// 底部标签后面的按钮。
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
        // 侧栏和底部位置固定
        draggable: Some(out),
        ..ItemPolicyRule::default().with_class(DockClassId::new(class)).with_close(close)
    }
}

/// 占位标签一直在主窗口里；这也让含有它的整组标签不会被一起拖走。
fn home_rule(zone: Zone) -> ItemPolicyRule {
    ItemPolicyRule { floatable: Some(false), draggable: Some(false), ..rule(zone).with_close(ClosePolicy::Disabled) }
}

/// 布局里都是我们自己放进去的面板，出错就是程序写错了；不值得让用户丢掉正在写的内容。
fn check<T>(result: Result<T, DockError>) -> Option<T> {
    result.inspect_err(|e| debug_assert!(false, "{e}")).ok()
}

impl Dock {
    /// 侧栏上下两组、底部一组；中间是空的。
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
            // 有问题时才打开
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

    /// 拆出来的窗口里，标签外面放什么。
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

    /// 底部标签后面放什么按钮。
    pub fn set_bottom_button(&mut self, button: impl Fn(&mut Window, &mut App) -> AnyElement + 'static) {
        self.bottom_button = Some(Rc::new(button));
    }

    /// 主窗口关了，拆出来的也都关掉。
    pub fn close_outs(&mut self, cx: &mut App) {
        self.workspace.update(cx, |w, cx| w.shutdown_pop_out_windows(cx));
    }

    /// 用户要关掉这个拆出来的窗口。返回能不能马上关；不能的话，先问里面的面板，都关了窗口就没有了。
    pub fn ask_close_out(&mut self, out: OutId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.workspace.update(cx, |w, cx| w.request_close_surface(out, window, cx))
    }

    /// 拆出来的窗口里的标签都放回主窗口。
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

    /// 拆成一个新窗口。
    pub fn take_out(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| {
            let Some(at) = w.dockspace().item_location(item(id)) else { return };
            check(w.pop_out_tab(at.node, TabKey::Item(item(id)), window, cx));
        });
    }

    /// 拆成一个新窗口，放在以前的位置；那里没有屏幕了就挪到看得见的地方。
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

    /// 拆出来的窗口在屏幕上哪里。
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

    /// 面板在哪个窗口里；窗口还没有开好时是 `None`。
    pub fn window_of(&self, id: PanelId, cx: &App) -> Option<AnyWindowHandle> {
        let w = self.workspace.read(cx);
        w.surface_window_handle(w.dockspace().item_location(item(id))?.surface)
    }

    /// 主窗口的这一区空着，又正在拖这一类的标签，就露出占位，才有地方放。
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

    /// 看看哪些面板关掉了、哪些换到了前面，告诉它们。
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
        // 先收起旧的，再露出新的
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

    /// 主窗口中间的各组标签，从左到右、从上到下；后面是拆出来的窗口里的。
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

    /// 面板所在的那一组。
    pub fn group_of(&self, id: PanelId, cx: &App) -> Option<Group> {
        self.groups(cx).into_iter().find(|group| group.panels.contains(&id))
    }

    /// 主窗口的这一区里，新标签该去的那一组。
    pub fn group_in(&self, zone: Zone, cx: &App) -> Option<Group> {
        let mut groups = self.groups(cx).into_iter().filter(|group| group.zone == zone && group.out.is_none());
        // 预览放在最右边，所以编辑区要最后一组
        if zone == Zone::Edit { groups.next_back() } else { groups.next() }
    }

    /// 主窗口这一区的最后一个标签，都没有就是占位标签。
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

    /// 在主窗口放进一个新面板，换到它。`after` 是放在哪个面板后面；没有给，或者它在别的窗口里，就放在那一区的最后。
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

    /// 换到这个面板，收起的那一边也打开；焦点不变。
    pub fn select(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| {
            if w.dockspace().item_location(item(id)).is_none() {
                return;
            }
            check(w.dockspace_mut().activate_item(item(id)));
            // 不要它抢焦点
            w.dockspace_mut().drain_effects();
            w.flush_effects(cx);
        });
    }

    /// 换到这个面板，它那个窗口的焦点也过去；窗口不会因此跑到最前面。
    pub fn focus(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        self.select(id, cx);
        let focus = self.workspace.read(cx).panel(item(id)).and_then(|panel| panel.focus_handle(cx));
        let (Some(focus), Some(place)) = (focus, self.window_of(id, cx)) else { return };
        if place.window_id() == window.window_handle().window_id() {
            focus.focus(window, cx);
        } else {
            // 那个窗口可能正在处理事情，等一等
            cx.defer(move |cx| {
                let _ = place.update(cx, |_, window, cx| focus.focus(window, cx));
            });
        }
    }

    /// 拆出来的窗口里正显示的面板，和它的名字。
    pub fn shown_in(&self, out: OutId, cx: &App) -> Option<(PanelId, SharedString)> {
        let id = self.groups(cx).into_iter().find(|group| group.out == Some(out))?.shown?;
        Some((id, self.workspace.read(cx).panel(item(id))?.title_text(cx)))
    }

    /// 这个面板正露在外面：标签在前面，那一边也没有收起来。
    pub fn is_shown(&self, id: PanelId, cx: &App) -> bool {
        let active = self.workspace.read(cx).dockspace().item_location(item(id)).is_some_and(|at| at.active);
        let open = |zone| match zone {
            Zone::Side => self.is_open(Edge::Left, cx),
            Zone::Bottom => self.is_open(Edge::Bottom, cx),
            _ => true,
        };
        active && self.panels.get(&id).is_some_and(|slot| open(slot.zone))
    }

    /// 关掉一个面板，不问。
    pub fn remove(&mut self, id: PanelId, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| check(w.remove_item(item(id), cx)));
    }

    /// 移到另一个面板后面，并换到它。
    pub fn move_after(&mut self, id: PanelId, after: PanelId, cx: &mut Context<Self>) {
        if id == after {
            return;
        }
        // 没有现成的接口；取下来再放上去，中间不会画出来
        self.workspace.update(cx, |w, _| check(w.dockspace_mut().remove_item(item(id))));
        self.put(item(id), item(after), cx);
        self.select(id, cx);
    }

    /// 从它那一组里分出去，自成一栏。那一组只有它自己时不动。
    pub fn split(&mut self, id: PanelId, beside: Beside, cx: &mut Context<Self>) {
        let Some(group) = self.group_of(id, cx).filter(|group| group.panels.len() > 1) else { return };
        let zone = match beside {
            Beside::Right => DropZone::Right,
            Beside::Below => DropZone::Bottom,
        };
        self.workspace.update(cx, |w, cx| {
            check(w.dockspace_mut().split_tab(group.node, TabKey::Item(item(id)), zone));
            // 不要它抢焦点
            w.dockspace_mut().drain_effects();
            w.flush_effects(cx);
        });
    }

    /// 这一边是不是打开着。
    pub fn is_open(&self, edge: Edge, cx: &App) -> bool {
        self.workspace.read(cx).dockspace().is_edge_dock_open(MAIN_SURFACE, side(edge))
    }

    /// 打开或收起这一边。
    pub fn set_open(&mut self, edge: Edge, open: bool, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| check(w.set_edge_dock_open(MAIN_SURFACE, side(edge), open, cx)));
    }

    /// 有一段收起或展开了，重新摆一次。
    pub fn folds_changed(&mut self, cx: &mut Context<Self>) {
        self.workspace.update(cx, |_, cx| cx.notify());
    }

    /// 可以收起来的一段的标题。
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

    /// 标签在窗口里的位置，画过才有。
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

/// 看看摆放有什么变化。建网页的时候主窗口正忙，这时的通知不能丢，过一会儿再看一次。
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

/// 标签栏的样子和文字。每次画的时候都重新取，换语言、换颜色以后不用另外通知。
struct Skin {
    dock: WeakEntity<Dock>,
    /// 正在拖的标签能不能拆成新窗口。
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

    /// 侧栏窄，标签又少，不放按钮。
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
        // 它自带的“放回去”不认识我们的占位标签，用自己的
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
