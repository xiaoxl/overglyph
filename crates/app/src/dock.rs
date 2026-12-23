//! 标签、分栏和侧栏的摆放。只有这个文件直接用 dockspace，换掉它时不用改别处。
//!
//! 主窗口中间左边是编辑区，右边是预览区。每一区里有一个平时隐藏的占位标签，所以关光了也还有位置，
//! 再打开时回到原处。不同类的标签不能放在一起，由 dockspace 的规则保证。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseToken, DockClassId, DockError, DockLayout, DockNode, DockPolicy, DockRoot,
    DockSide, DockSurface, DropZone, EdgeDockSpec, ItemId, ItemPolicyRule, MAIN_ROOT, MAIN_SURFACE, PaneSizing, RootId,
    TabKey,
};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::*;
use gpui_kit_dockspace::skin::{DockChromeSkin, DockStyle, GpuiKitDockSkin, TabBarRenderContext, TabIndicatorScope};
use gpui_kit_dockspace::{DockPanelHandle, DockPanelView, DockSurfaceView, DockWorkspace};
use i18n::{Msg, t};

pub use dockspace::NodeId;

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
    /// 问题面板。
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
        let Some(note) = panel.note() else { return panel.title().into_any_element() };
        let note = div().text_xs().text_color(cx.theme().muted_foreground).child(note);
        h_flex().gap_1().child(panel.title()).child(note).into_any_element()
    }

    fn sizing(&self, _: &App) -> PaneSizing {
        PaneSizing::default()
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

/// 中间的一组标签。
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// 编号。
    pub node: NodeId,
    /// 哪一区的。
    pub zone: Zone,
    /// 里面的面板，按顺序。
    pub panels: Vec<PanelId>,
    /// 现在显示的那个。
    pub shown: Option<PanelId>,
}

/// 摆放有变化：打开、关掉、拖动或者换了标签。
pub struct Changed;

/// 主窗口里所有的面板，和它们的位置。
pub struct Dock {
    workspace: Entity<DockWorkspace>,
    surface: Entity<DockSurfaceView>,
    panels: HashMap<PanelId, Slot>,
    /// 编辑区和预览区的占位标签。
    homes: [ItemId; 2],
    version: u64,
    dragging: bool,
    _subscription: Subscription,
}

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
        Zone::Bottom => ("bottom", ClosePolicy::Disabled),
    };
    ItemPolicyRule::default().with_class(DockClassId::new(class)).with_close(close)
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
            .with_item_rule(homes[0], rule(Zone::Edit))
            .with_item_rule(homes[1], rule(Zone::Preview));
        let policy = DockPolicy { allow_zoom: false, allow_multiview: false, ..policy };
        let workspace = DockWorkspace::new(layout, policy, cx)?;
        workspace.update(cx, |w, cx| {
            w.set_skin(Skin, cx);
            for home in homes {
                w.set_item_visibility(home, false, cx)?;
            }
            edges.into_iter().flatten().try_for_each(|edge| w.set_edge_dock(MAIN_SURFACE, edge, cx))
        })?;
        let mut dock = Dock {
            surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
            _subscription: cx.observe_in(&workspace, window, Self::changed),
            workspace,
            panels: HashMap::new(),
            homes,
            version: 0,
            dragging: false,
        };
        for panel in side.into_iter().flatten().chain(bottom) {
            dock.register(panel, cx);
        }
        Ok(dock)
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
    fn changed(&mut self, workspace: Entity<DockWorkspace>, window: &mut Window, cx: &mut Context<Self>) {
        let space = workspace.read(cx).dockspace();
        let (dragging, version) = (space.is_dragging(), space.version());
        if std::mem::replace(&mut self.dragging, dragging) != dragging {
            for slot in self.panels.values() {
                slot.hooks.on_dragged_over(dragging, window, cx);
            }
        }
        let space = workspace.read(cx).dockspace();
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

    /// 中间的各组标签，从左到右、从上到下。
    pub fn groups(&self, cx: &App) -> Vec<Group> {
        let space = self.workspace.read(cx).dockspace();
        let mut found: Vec<Group> = vec![];
        for id in space.main_root(MAIN_SURFACE).map(|root| space.items_in_root(root)).unwrap_or_default() {
            let (Some(slot), Some(at)) = (self.panels.get(&panel_id(id)), space.item_location(id)) else { continue };
            if found.last().is_none_or(|group| group.node != at.node) {
                found.push(Group { node: at.node, zone: slot.zone, panels: vec![], shown: None });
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

    /// 这一区里新标签该去的那一组。
    pub fn group_in(&self, zone: Zone, cx: &App) -> Option<Group> {
        let mut groups = self.groups(cx).into_iter().filter(|group| group.zone == zone);
        // 预览放在最右边，所以编辑区要最后一组
        if zone == Zone::Edit { groups.next_back() } else { groups.next() }
    }

    /// 放进一个新面板，换到它。`after` 是放在哪个面板后面；没有给就放在它那一区的最后。
    pub fn add(&mut self, panel: impl Into<NewPanel>, after: Option<PanelId>, cx: &mut Context<Self>) {
        let panel = panel.into();
        let (id, zone) = (panel.id, panel.zone);
        let last = || self.group_in(zone, cx)?.panels.last().copied();
        let home = self.homes[usize::from(zone == Zone::Preview)];
        let after = after.or_else(last).map_or(home, item);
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

    /// 换到这个面板，焦点也过去。
    pub fn focus(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| {
            if w.dockspace().item_location(item(id)).is_some() {
                check(w.activate_item(item(id), cx));
            }
        });
        let focus = self.workspace.read(cx).panel(item(id)).and_then(|panel| panel.focus_handle(cx));
        if let Some(focus) = focus {
            focus.focus(window, cx);
        }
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
        self.workspace.update(cx, |w, cx| check(w.split_tab(group.node, TabKey::Item(item(id)), zone, cx)));
    }

    /// 这一边是不是打开着。
    pub fn is_open(&self, edge: Edge, cx: &App) -> bool {
        self.workspace.read(cx).dockspace().is_edge_dock_open(MAIN_SURFACE, side(edge))
    }

    /// 打开或收起这一边。
    pub fn set_open(&mut self, edge: Edge, open: bool, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| check(w.set_edge_dock_open(MAIN_SURFACE, side(edge), open, cx)));
    }

    /// 标签在窗口里的位置，画过才有。
    pub fn tab_bounds(&self, id: PanelId, cx: &App) -> Option<Bounds<Pixels>> {
        let w = self.workspace.read(cx);
        let at = w.dockspace().item_location(item(id))?;
        w.measured_tab_bounds(at.surface, at.node, TabKey::Item(item(id)))
    }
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
struct Skin;

impl DockChromeSkin for Skin {
    fn resolve_style(&self, cx: &App) -> DockStyle {
        let mut style = DockStyle::from_kit_theme(cx.theme());
        style.metrics.show_default_actions_menu = false;
        style.metrics.tab_indicator_scope = TabIndicatorScope::ActiveTab;
        let labels = &mut style.labels;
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
            (&mut labels.outside_workspace, Msg::DockNotHere),
            (&mut labels.dock_hint, Msg::DockHere),
        ] {
            *label = t(msg).into();
        }
        style
    }

    /// 侧栏窄，标签又少，不放按钮。
    fn render_tab_bar(&self, ctx: TabBarRenderContext<'_>, window: &mut Window, cx: &mut App) -> AnyElement {
        let mut style = self.resolve_style(cx);
        let side = ctx.collapsible_edge_dock.is_some_and(|(side, _)| side == DockSide::Left);
        style.metrics.show_tab_list_button = !side;
        let collapsible_edge_dock = ctx.collapsible_edge_dock.filter(|_| !side);
        let ctx = TabBarRenderContext { collapsible_edge_dock, ..ctx };
        GpuiKitDockSkin::default().with_style(style).render_tab_bar(ctx, window, cx)
    }
}
