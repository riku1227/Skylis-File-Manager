use super::*;
use crate::motion::spring;
use gpui::{EntityId, Pixels, RenderImage, SharedString, SpringState, img};
use std::{sync::Arc, time::Instant};

const TAB_WIDTH: f32 = 180.;
const TAB_PITCH: f32 = TAB_WIDTH + 4.;
const MAX_CLOSING_TABS: usize = 8;
const PILL_SETTLE_EPSILON: f32 = 0.002;
const PILL_MAX_TRAVEL_PITCHES: f32 = 3.0;

#[derive(Default)]
pub(super) struct TabStripMotion {
    slots: Vec<Slot>,
    pill: Option<ActivePill>,
    reveal: Option<EntityId>,
    last_spacer_enabled: Option<bool>,
    hovered: Option<EntityId>,
    released_images: Vec<Arc<RenderImage>>,
    needs_icon_flush: bool,
}

struct ActivePill {
    active_id: EntityId,
    /// Pill edges in normalized tab-pitch units (1.0 == TAB_PITCH).
    left: SpringState,
    right: SpringState,
    /// Exact snapped pixel `(left, width)` used when settled to avoid f32 round-trip drift.
    settled_bounds: (f32, f32),
    travel_right: bool,
    moving: bool,
    painted_at: Option<Instant>,
}

struct Slot {
    id: EntityId,
    width: Option<WidthMotion>,
    face: Option<TabFace>,
    closing: bool,
    exit_opacity: f32,
}

struct WidthMotion {
    spring: SpringState,
    painted_at: Option<Instant>,
}

#[derive(Clone)]
struct TabFace {
    label: SharedString,
    image: Option<Arc<RenderImage>>,
    icon_path: Option<&'static str>,
    active: bool,
}

impl Slot {
    fn new(id: EntityId) -> Self {
        Self {
            id,
            width: None,
            face: None,
            closing: false,
            exit_opacity: 1.,
        }
    }

    fn fraction(&self) -> f32 {
        self.width
            .as_ref()
            .map_or(1., |width| width.spring.position.clamp(0., 1.))
    }

    fn opacity(&self) -> f32 {
        let fraction = self.fraction();
        if self.closing {
            ((fraction - 0.4) / 0.6).clamp(0., self.exit_opacity)
        } else {
            ((fraction - 0.5) / 0.5).clamp(0., 1.)
        }
    }

    fn pitch(&self, snap: &impl Fn(Pixels) -> Pixels) -> Pixels {
        snap(px(TAB_PITCH * self.fraction()))
    }
}

impl TabStripMotion {
    pub(super) fn new(ids: impl IntoIterator<Item = EntityId>) -> Self {
        Self {
            slots: ids.into_iter().map(Slot::new).collect(),
            pill: None,
            reveal: None,
            last_spacer_enabled: None,
            hovered: None,
            released_images: Vec::new(),
            needs_icon_flush: false,
        }
    }

    fn snap_pill(&mut self) {
        self.pill = None;
    }

    /// Keeps enter/leave events order-independent: a stale leave must not
    /// clear a tab that was entered in the same frame.
    fn set_hovered(&mut self, id: EntityId, hovered: bool) -> bool {
        if hovered {
            let changed = self.hovered != Some(id);
            self.hovered = Some(id);
            changed
        } else if self.hovered == Some(id) {
            self.hovered = None;
            true
        } else {
            false
        }
    }

    fn clear_hovered(&mut self, id: EntityId) {
        if self.hovered == Some(id) {
            self.hovered = None;
        }
    }

    fn record_released_slot(&mut self, slot: Slot) {
        if let Some(image) = slot.face.and_then(|face| face.image) {
            if Arc::strong_count(&image) == 1 {
                self.released_images.push(image);
            } else {
                drop(image);
                self.needs_icon_flush = true;
            }
        }
    }

    fn index_before_live(&self, index: usize) -> usize {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| !slot.closing)
            .nth(index)
            .map_or(self.slots.len(), |(index, _)| index)
    }

    /// Moving a tab between positions/windows does not create a closing copy.
    /// Intentionally snaps the active pill so reorder/transfer lands directly on the drop slot.
    pub(super) fn insert(&mut self, index: usize, id: EntityId) {
        self.snap_pill();
        self.slots
            .insert(self.index_before_live(index), Slot::new(id));
    }

    pub(super) fn open(&mut self, index: usize, id: EntityId, reduce_motion: bool) {
        let mut slot = Slot::new(id);
        if !reduce_motion {
            slot.width = Some(WidthMotion {
                spring: SpringState {
                    position: 0.,
                    velocity: 0.,
                },
                painted_at: None,
            });
        }
        self.slots.insert(self.index_before_live(index), slot);
        self.reveal = Some(id);
    }

    /// Used for reorder, cross-window transfer, and instant removal; intentionally snaps the pill.
    pub(super) fn remove(&mut self, id: EntityId) {
        self.snap_pill();
        self.clear_hovered(id);
        let mut i = 0;
        while i < self.slots.len() {
            if self.slots[i].id == id {
                let removed = self.slots.remove(i);
                self.record_released_slot(removed);
            } else {
                i += 1;
            }
        }
        if self.reveal == Some(id) {
            self.reveal = None;
        }
    }

    /// `is_active` is the logical selection, which can move ahead of the
    /// painted pill when a switch and close happen before the next draw.
    pub(super) fn close(&mut self, id: EntityId, is_active: bool, reduce_motion: bool) {
        self.clear_hovered(id);
        if is_active || self.pill.as_ref().is_some_and(|pill| pill.active_id == id) {
            self.snap_pill();
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) else {
            return;
        };
        if reduce_motion || slot.face.is_none() || slot.fraction() == 0. {
            self.remove(id);
            return;
        }
        // Closing while still entering reverses the width from the last painted
        // position and velocity. Its face can only get dimmer.
        slot.exit_opacity = slot.opacity();
        slot.closing = true;
        let width = slot.width.get_or_insert(WidthMotion {
            spring: SpringState {
                position: 1.,
                velocity: 0.,
            },
            painted_at: None,
        });
        width.painted_at = None;
        let closing_count = self.slots.iter().filter(|slot| slot.closing).count();
        if closing_count > MAX_CLOSING_TABS
            && let Some(old) = self
                .slots
                .iter()
                .position(|slot| slot.closing && slot.id != id)
        {
            let removed = self.slots.remove(old);
            self.record_released_slot(removed);
        }
    }

    fn advance(&mut self, now: Instant, reduce_motion: bool) -> bool {
        let mut moving = false;
        let mut i = 0;
        while i < self.slots.len() {
            let keep = {
                let slot = &mut self.slots[i];
                if let Some(width) = &mut slot.width {
                    if !reduce_motion {
                        let config = if slot.closing {
                            spring::SNAPPY
                        } else {
                            spring::BRISK
                        };
                        let target = if slot.closing { 0. } else { 1. };
                        let elapsed = width
                            .painted_at
                            .replace(now)
                            .map_or(0., |last| now.saturating_duration_since(last).as_secs_f32());
                        width.spring = config.step(width.spring, target, elapsed);
                        if !config.is_settled(width.spring, target, 0.02) {
                            moving = true;
                            true
                        } else {
                            slot.width = None;
                            !slot.closing
                        }
                    } else {
                        slot.width = None;
                        !slot.closing
                    }
                } else {
                    true
                }
            };
            if keep {
                i += 1;
            } else {
                let removed = self.slots.remove(i);
                self.record_released_slot(removed);
            }
        }
        moving
    }

    fn active_target_bounds(
        &self,
        active_id: EntityId,
        snap: &impl Fn(Pixels) -> Pixels,
    ) -> Option<(f32, f32, bool)> {
        let mut offset = px(0.);
        for slot in &self.slots {
            if !slot.closing && slot.id == active_id {
                let left = f32::from(offset);
                let width = f32::from(snap(px(TAB_WIDTH * slot.fraction())));
                return Some((left, left + width, slot.width.is_some()));
            }
            offset += slot.pitch(snap);
        }
        None
    }

    fn advance_pill(
        &mut self,
        active_id: Option<EntityId>,
        now: Instant,
        reduce_motion: bool,
        snap: &impl Fn(Pixels) -> Pixels,
    ) -> bool {
        let Some(active_id) = active_id else {
            self.snap_pill();
            return false;
        };
        let Some((left_px, right_px, opening)) = self.active_target_bounds(active_id, snap) else {
            self.snap_pill();
            return false;
        };
        if opening {
            // An opening tab paints its own clipped active face until settled.
            self.snap_pill();
            return false;
        }
        let settled_bounds = (left_px, (right_px - left_px).max(0.));
        let target_left = left_px / TAB_PITCH;
        let target_right = right_px / TAB_PITCH;
        if reduce_motion || self.pill.is_none() {
            self.pill = Some(ActivePill {
                active_id,
                left: SpringState {
                    position: target_left,
                    velocity: 0.,
                },
                right: SpringState {
                    position: target_right,
                    velocity: 0.,
                },
                settled_bounds,
                travel_right: true,
                moving: false,
                painted_at: None,
            });
            return false;
        }
        let pill = self.pill.as_mut().expect("pill initialized above");
        pill.settled_bounds = settled_bounds;
        if pill.active_id != active_id {
            let center_delta =
                ((target_left + target_right) - (pill.left.position + pill.right.position)) * 0.5;
            pill.travel_right = center_delta >= 0.;
            if center_delta.abs() > PILL_MAX_TRAVEL_PITCHES {
                let shift = if pill.travel_right {
                    -PILL_MAX_TRAVEL_PITCHES
                } else {
                    PILL_MAX_TRAVEL_PITCHES
                };
                pill.left = SpringState {
                    position: target_left + shift,
                    velocity: 0.,
                };
                pill.right = SpringState {
                    position: target_right + shift,
                    velocity: 0.,
                };
            }
            // Every target change starts a fresh trajectory. Keeping the last
            // painted timestamp would otherwise apply a paused frame's elapsed
            // time to the new target and skip the reversal.
            pill.painted_at = None;
            pill.active_id = active_id;
            pill.moving = true;
        }
        if !pill.moving {
            pill.left = SpringState {
                position: target_left,
                velocity: 0.,
            };
            pill.right = SpringState {
                position: target_right,
                velocity: 0.,
            };
            return false;
        }
        let elapsed = pill
            .painted_at
            .replace(now)
            .map_or(0., |last| now.saturating_duration_since(last).as_secs_f32());
        let (left_cfg, right_cfg) = if pill.travel_right {
            (spring::BRISK, spring::SNAPPY)
        } else {
            (spring::SNAPPY, spring::BRISK)
        };
        pill.left = left_cfg.step(pill.left, target_left, elapsed);
        pill.right = right_cfg.step(pill.right, target_right, elapsed);
        if left_cfg.is_settled(pill.left, target_left, PILL_SETTLE_EPSILON)
            && right_cfg.is_settled(pill.right, target_right, PILL_SETTLE_EPSILON)
        {
            pill.left = SpringState {
                position: target_left,
                velocity: 0.,
            };
            pill.right = SpringState {
                position: target_right,
                velocity: 0.,
            };
            pill.moving = false;
            pill.painted_at = None;
            false
        } else {
            true
        }
    }

    fn is_pill_moving(&self) -> bool {
        self.pill.as_ref().is_some_and(|pill| pill.moving)
    }

    fn pill_bounds(&self) -> Option<(f32, f32)> {
        let pill = self.pill.as_ref()?;
        if !pill.moving {
            let (left, width) = pill.settled_bounds;
            return (width >= 1.0).then_some((left, width));
        }
        let left = pill.left.position.min(pill.right.position) * TAB_PITCH;
        let right = pill.left.position.max(pill.right.position) * TAB_PITCH;
        let width = (right - left).max(0.);
        (width >= 1.0).then_some((left, width))
    }

    pub(super) fn drop_slot(&self, x: Pixels, window: &Window) -> usize {
        self.insertion_at(x, |width| window.pixel_snap(width))
    }

    pub(super) fn live_tab_at(&self, x: Pixels, window: &Window) -> Option<EntityId> {
        let snap = |width| window.pixel_snap(width);
        let mut offset = px(0.);
        for slot in &self.slots {
            let edge = offset + slot.pitch(&snap);
            if x >= offset && x < edge {
                // A folded tab is clipped to its visible face; its trailing gap is inert.
                return (!slot.closing && x < offset + snap(px(TAB_WIDTH * slot.fraction())))
                    .then_some(slot.id);
            }
            offset = edge;
        }
        None
    }

    fn insertion_at(&self, x: Pixels, snap: impl Fn(Pixels) -> Pixels) -> usize {
        let mut offset = px(0.);
        let mut live = 0;
        for slot in &self.slots {
            let pitch = slot.pitch(&snap);
            if !slot.closing {
                if x < offset + pitch / 2. {
                    return live;
                }
                live += 1;
            }
            offset += pitch;
        }
        live
    }
}

impl Explorer {
    pub(super) fn render_tab_strip(
        &mut self,
        t: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let snap = |width| window.pixel_snap(width);
        let now = cx.background_executor().now();
        let reduce_motion = cx.reduce_motion();
        let active_id = self.tabs.get(self.active).map(Entity::entity_id);
        let motion = &mut self.tab_motion;
        let widths_moving = motion.advance(now, reduce_motion);
        let pill_moving = motion.advance_pill(active_id, now, reduce_motion, &snap);
        if widths_moving || pill_moving {
            window.request_animation_frame();
        }
        let width = motion
            .slots
            .iter()
            .map(|slot| slot.pitch(&snap))
            .sum::<Pixels>();
        let spacer_enabled = self.preferences.read(cx).value.tab_bar_left_spacer;
        if motion.last_spacer_enabled.replace(spacer_enabled) == Some(false) && spacer_enabled {
            motion.reveal = active_id;
        }
        if !cx.has_active_drag()
            && let Some(id) = motion.reveal.take()
            && self.tabs[self.active].entity_id() == id
            && let Some(index) = motion
                .slots
                .iter()
                .position(|slot| slot.id == id && !slot.closing)
        {
            self.tab_scroll.scroll_to_item(index + 1); // The backdrop wrapper is child zero.
            if motion.slots[index].width.is_some() {
                motion.reveal = Some(id);
            }
        }
        // Layer 1 (inactive tab capsules) + Layer 2 (stretching active pill) sit inside
        // a full-strip-width non-interactive container under the viewport-sized canvas
        // wrapper so child zero's index and canvas bounds remain unchanged.
        let pill_in_flight = motion.is_pill_moving();
        let hovered = motion.hovered;
        let mut bg_layer = div().absolute().top_0().left_0().w(width).h_full();
        {
            let mut bg_offset = px(0.);
            for slot in &motion.slots {
                if !slot.closing
                    && slot.width.is_none()
                    && (Some(slot.id) != active_id || pill_in_flight)
                {
                    // Hover stays beneath the moving pill so its translucent
                    // fill never cuts across the active capsule.
                    let bg = if Some(slot.id) != active_id && hovered == Some(slot.id) {
                        t.c("tab.hover.bg")
                    } else {
                        t.c("tab.bg")
                    };
                    bg_layer = bg_layer.child(
                        div()
                            .absolute()
                            .top_0()
                            .left(bg_offset)
                            .w(px(TAB_WIDTH))
                            .h(px(28.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.c("tab.border"))
                            .bg(bg),
                    );
                }
                bg_offset += slot.pitch(&snap);
            }
        }
        if let Some((pill_left, pill_width)) = motion.pill_bounds() {
            bg_layer = bg_layer.child(
                div()
                    .debug_selector(|| "active-tab-pill".into())
                    .absolute()
                    .top_0()
                    .left(snap(px(pill_left)))
                    .w(snap(px(pill_width)))
                    .h(px(28.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("tab.active.border"))
                    .bg(t.c("tab.active.bg")),
            );
        }
        let mut strip = div()
            .id("tabs")
            .debug_selector(|| "tab-strip".into())
            .relative()
            .flex()
            .items_center()
            .min_w_0()
            .w(width)
            .h(px(28.))
            .max_w_full()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .on_scroll(cx.listener(|this, _, _, _| this.tab_motion.reveal = None))
            .child(
                div()
                    .absolute()
                    .size_full()
                    .child(
                        gpui::canvas(
                            {
                                let bounds = self.tab_strip.clone();
                                let scroll = self.tab_scroll.clone();
                                move |rect, _, _| {
                                    bounds.set(gpui::Bounds::new(
                                        rect.origin - scroll.offset(),
                                        rect.size,
                                    ));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(bg_layer),
            );
        let mut live_tabs = self.tabs.iter().enumerate();
        let mut offset = px(0.);
        let mut drop_left = None;
        let mut flush_icons = false;
        for slot in &mut motion.slots {
            let id = slot.id;
            let face = if slot.closing {
                let Some(mut face) = slot.face.clone() else {
                    continue;
                };
                face.active = false;
                tab_face(("closing-tab", id), face, true, t)
                    .debug_selector(|| "closing-tab-face".into())
                    .child(close_mark(t))
            } else {
                let (index, tab) = live_tabs.next().expect("each live slot owns a tab");
                let live_id = tab.entity_id();
                debug_assert_eq!(live_id, id);
                if self.drop_slot == Some(index) {
                    drop_left = Some(offset);
                }
                let tab = tab.read(cx);
                let label = tab.label().into();
                let path = tab.path().map(std::path::Path::to_path_buf);
                let icon_path = path.is_none().then(|| {
                    if tab.is_archive() {
                        "icons/file.svg"
                    } else {
                        "icons/home.svg"
                    }
                });
                let face = TabFace {
                    label,
                    image: path.as_deref().and_then(|path| {
                        self.icons.update(cx, |icons, cx| {
                            icons.get_navigation(
                                path,
                                true,
                                (14. * window.scale_factor()).ceil() as u32,
                                cx,
                            )
                        })
                    }),
                    icon_path,
                    active: index == self.active,
                };
                if let Some(old_image) = slot.face.replace(face.clone()).and_then(|old| old.image)
                    && face
                        .image
                        .as_ref()
                        .is_none_or(|new| !Arc::ptr_eq(&old_image, new))
                {
                    if Arc::strong_count(&old_image) == 1 {
                        cx.drop_image(old_image, None);
                    } else {
                        drop(old_image);
                        flush_icons = true;
                    }
                }
                live_tab_face(live_id, face, slot.width.is_some(), self.mode, t, cx)
            };
            let pitch = slot.pitch(&snap);
            offset += pitch;
            let shell = div().w(pitch).h(px(28.)).flex_shrink_0();
            strip = strip.child(if slot.width.is_some() {
                shell.child(
                    div()
                        .relative()
                        .w(snap(px(TAB_WIDTH * slot.fraction())))
                        .h_full()
                        .overflow_hidden()
                        .when(slot.closing, |d| d.block_mouse_except_scroll())
                        .child(face.opacity(slot.opacity()).absolute().top_0().left_0()),
                )
            } else {
                shell.child(face)
            });
        }
        debug_assert!(live_tabs.next().is_none());
        for image in motion.released_images.drain(..) {
            if Arc::strong_count(&image) == 1 {
                cx.drop_image(image, None);
            } else {
                drop(image);
                flush_icons = true;
            }
        }
        if std::mem::take(&mut motion.needs_icon_flush) || flush_icons {
            self.icons
                .update(cx, |icons, cx| icons.flush_pending_drops(cx));
        }
        if self.drop_slot.is_some() {
            strip = strip.child(
                div()
                    .absolute()
                    .left(drop_left.unwrap_or(offset))
                    .top(px(2.))
                    .w(px(2.))
                    .h(px(24.))
                    .bg(t.c("focus.ring")),
            );
        }
        strip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn face() -> TabFace {
        TabFace {
            label: "Tab".into(),
            image: None,
            icon_path: None,
            active: true,
        }
    }

    #[test]
    fn a_partially_opened_tab_closes_from_its_painted_width_and_opacity() {
        let now = Instant::now();
        let first = 1.into();
        let second = 2.into();
        let mut strip = TabStripMotion::new([first]);
        strip.open(1, second, false);
        assert!(strip.advance(now, false));
        assert_eq!(strip.slots[1].fraction(), 0.);
        let early = now + Duration::from_millis(16);
        assert!(strip.advance(early, false));
        assert!(strip.slots[1].fraction() > 0.);
        assert_eq!(strip.slots[1].opacity(), 0.);
        let middle = now + Duration::from_millis(40);
        assert!(strip.advance(middle, false));
        let slot = &mut strip.slots[1];
        slot.face = Some(face());
        let (fraction, opacity) = (slot.fraction(), slot.opacity());
        assert!(fraction > 0.5 && fraction < 1. && opacity > 0. && opacity < 1.);
        strip.close(second, false, false);
        assert!(strip.advance(middle, false));
        assert!(strip.slots[1].closing);
        assert_eq!(strip.slots[1].fraction(), fraction);
        assert_eq!(strip.slots[1].opacity(), opacity);
        assert!(!strip.advance(middle + Duration::from_millis(180), false));
        assert_eq!(strip.slots.len(), 1);
    }

    #[test]
    fn drag_slots_follow_painted_widths_and_do_not_count_closing_tabs() {
        let first = 1.into();
        let second = 2.into();
        let third = 3.into();
        let mut strip = TabStripMotion::new([first, second, third]);
        assert_eq!(strip.insertion_at(px(90.), core::convert::identity), 0);
        assert_eq!(strip.insertion_at(px(94.), core::convert::identity), 1);
        assert_eq!(strip.insertion_at(px(368.), core::convert::identity), 2);
        strip.slots[1].face = Some(face());
        strip.close(second, false, false);
        let now = Instant::now();
        strip.advance(now, false);
        strip.advance(now + Duration::from_millis(22), false);
        let third_start = strip.slots[0].pitch(&core::convert::identity)
            + strip.slots[1].pitch(&core::convert::identity);
        assert!(third_start > px(184.) && third_start < px(368.));
        assert_eq!(
            strip.insertion_at(third_start + px(91.), core::convert::identity),
            1
        );
        assert_eq!(
            strip.insertion_at(third_start + px(93.), core::convert::identity),
            2
        );
        strip.open(1, 4.into(), false);
        assert!(!strip.advance(now, true));
        assert_eq!(
            strip.slots.iter().map(|slot| slot.id).collect::<Vec<_>>(),
            [first, 4.into(), third]
        );
        assert!(strip.slots.iter().all(|slot| slot.fraction() == 1.));
    }

    #[test]
    fn removed_slots_track_shared_and_sole_owned_tab_images() {
        let first = 1.into();
        let second = 2.into();
        let shared = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(16, 16),
        )]));
        let sole = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(16, 16),
        )]));
        let mut strip = TabStripMotion::new([first, second]);
        strip.slots[0].face = Some(TabFace {
            image: Some(shared.clone()),
            ..face()
        });
        strip.slots[1].face = Some(TabFace {
            image: Some(sole),
            ..face()
        });

        strip.remove(first);
        assert_eq!(Arc::strong_count(&shared), 1);
        assert!(strip.needs_icon_flush);
        assert!(strip.released_images.is_empty());

        strip.remove(second);
        assert_eq!(strip.released_images.len(), 1);
        assert_eq!(Arc::strong_count(&strip.released_images[0]), 1);
    }

    #[test]
    fn active_pill_stretches_and_settles_in_both_directions() {
        let now = Instant::now();
        let first = 1.into();
        let second = 2.into();
        let third = 3.into();
        let snap = |w: Pixels| w;
        let mut strip = TabStripMotion::new([first, second, third]);

        // Initial frame snaps with zero animation.
        assert!(!strip.advance_pill(Some(first), now, false, &snap));
        assert_eq!(strip.pill_bounds(), Some((0., TAB_WIDTH)));

        // Switch right: leading right edge moves faster than trailing left edge -> width stretches.
        assert!(strip.advance_pill(Some(third), now, false, &snap));
        assert!(strip.advance_pill(Some(third), now + Duration::from_millis(28), false, &snap));
        let (mid_left, mid_width) = strip.pill_bounds().unwrap();
        assert!(mid_left > 0. && mid_left < 2. * TAB_PITCH);
        assert!(
            mid_width > TAB_WIDTH + 10.,
            "expected right-travel stretch, got width {mid_width}"
        );

        // Settles cleanly at third tab.
        assert!(!strip.advance_pill(Some(third), now + Duration::from_millis(250), false, &snap));
        assert_eq!(strip.pill_bounds(), Some((2. * TAB_PITCH, TAB_WIDTH)));

        // Switch left: leading left edge stretches before right edge catches up.
        let left_start = now + Duration::from_millis(300);
        assert!(strip.advance_pill(Some(first), left_start, false, &snap));
        assert!(strip.advance_pill(
            Some(first),
            left_start + Duration::from_millis(28),
            false,
            &snap
        ));
        let (back_left, back_width) = strip.pill_bounds().unwrap();
        assert!(back_left > 0. && back_left < 2. * TAB_PITCH);
        assert!(
            back_width > TAB_WIDTH + 10.,
            "expected left-travel stretch, got width {back_width}"
        );
        assert!(!strip.advance_pill(
            Some(first),
            left_start + Duration::from_millis(250),
            false,
            &snap
        ));
        assert_eq!(strip.pill_bounds(), Some((0., TAB_WIDTH)));
    }

    #[test]
    fn active_pill_handles_interruption_long_jumps_and_reduce_motion() {
        let now = Instant::now();
        let tabs: Vec<EntityId> = (1..=6).map(Into::into).collect();
        let snap = |w: Pixels| w;
        let mut strip = TabStripMotion::new(tabs.iter().copied());

        assert!(!strip.advance_pill(Some(tabs[0]), now, false, &snap));
        // Long jump (> 3 pitches) clamps starting anchor to 3 pitches before target.
        assert!(strip.advance_pill(Some(tabs[5]), now, false, &snap));
        let (start_left, start_width) = strip.pill_bounds().unwrap();
        assert!(
            (start_left - 2. * TAB_PITCH).abs() < 0.01 && (start_width - TAB_WIDTH).abs() < 0.01,
            "expected clamp to 3 pitches before tab 5, got ({start_left}, {start_width})"
        );

        // Mid-flight reversal never produces negative or inverted width.
        let t1 = now + Duration::from_millis(20);
        assert!(strip.advance_pill(Some(tabs[5]), t1, false, &snap));
        assert!(strip.advance_pill(Some(tabs[3]), t1 + Duration::from_millis(10), false, &snap));
        for ms in (20..=260).step_by(16) {
            let moving =
                strip.advance_pill(Some(tabs[3]), t1 + Duration::from_millis(ms), false, &snap);
            let (_, width) = strip.pill_bounds().unwrap();
            assert!(width >= 1.0);
            if !moving {
                break;
            }
        }
        assert_eq!(strip.pill_bounds(), Some((3. * TAB_PITCH, TAB_WIDTH)));

        // Reduced motion snaps immediately with zero frames.
        assert!(!strip.advance_pill(Some(tabs[0]), now + Duration::from_secs(1), true, &snap));
        assert_eq!(strip.pill_bounds(), Some((0., TAB_WIDTH)));
    }

    #[test]
    fn paused_mid_flight_reversal_keeps_painted_bounds_before_advancing() {
        let now = Instant::now();
        let first = 1.into();
        let second = 2.into();
        let third = 3.into();
        let snap = |w: Pixels| w;
        let mut strip = TabStripMotion::new([first, second, third]);

        assert!(!strip.advance_pill(Some(first), now, false, &snap));
        // Travel toward the third tab and paint until the pill is mid-flight.
        assert!(strip.advance_pill(Some(third), now, false, &snap));
        let t1 = now + Duration::from_millis(16);
        assert!(strip.advance_pill(Some(third), t1, false, &snap));
        let (left, width) = strip.pill_bounds().unwrap();
        let pill = strip.pill.as_ref().unwrap();
        let painted = (
            pill.left.position,
            pill.left.velocity,
            pill.right.position,
            pill.right.velocity,
        );
        assert!(left > 0. && left < 2. * TAB_PITCH);

        // Painting pauses for 250ms, then the user reverses to the first tab.
        let resumed = t1 + Duration::from_millis(250);
        assert!(strip.advance_pill(Some(first), resumed, false, &snap));
        let pill = strip.pill.as_ref().unwrap();
        assert!(
            (pill.left.position - painted.0).abs() < 1e-5
                && (pill.left.velocity - painted.1).abs() < 1e-5
                && (pill.right.position - painted.2).abs() < 1e-5
                && (pill.right.velocity - painted.3).abs() < 1e-5,
            "first retarget frame must preserve the last painted state"
        );
        assert!(pill.moving);
        let (retarget_left, retarget_width) = strip.pill_bounds().unwrap();
        assert!((retarget_left - left).abs() < 1e-4 && (retarget_width - width).abs() < 1e-4);

        // Subsequent frames advance and settle cleanly on the first tab.
        let mut settled = false;
        for ms in (16..=400).step_by(16) {
            if !strip.advance_pill(
                Some(first),
                resumed + Duration::from_millis(ms),
                false,
                &snap,
            ) {
                settled = true;
                break;
            }
        }
        assert!(settled, "reversal never settled");
        assert_eq!(strip.pill_bounds(), Some((0., TAB_WIDTH)));
    }

    #[test]
    fn closing_logically_active_tab_before_draw_snaps_to_the_successor() {
        let now = Instant::now();
        let first = 1.into();
        let second = 2.into();
        let third = 3.into();
        let snap = |w: Pixels| w;
        let mut strip = TabStripMotion::new([first, second, third]);
        for slot in &mut strip.slots {
            slot.face = Some(face());
        }

        // The pill is still settled on the first tab while logical selection
        // has already moved to the second, then the second closes.
        assert!(!strip.advance_pill(Some(first), now, false, &snap));
        strip.close(second, true, false);
        assert!(strip.advance(now, false));
        // The next draw creates the pill at the third slot instead of
        // animating all the way from the first.
        assert!(!strip.advance_pill(Some(third), now, false, &snap));
        assert_eq!(strip.pill_bounds(), Some((2. * TAB_PITCH, TAB_WIDTH)));

        // As the closed middle tab folds away, the pill tracks the successor
        // with zero lag.
        assert!(!strip.advance(now + Duration::from_millis(200), false));
        assert!(!strip.advance_pill(Some(third), now + Duration::from_millis(200), false, &snap));
        assert_eq!(strip.pill_bounds(), Some((TAB_PITCH, TAB_WIDTH)));
    }

    #[test]
    fn hovered_tab_clears_on_close_and_remove_without_stale_leaves() {
        let first = 1.into();
        let second = 2.into();
        let third = 3.into();
        let mut strip = TabStripMotion::new([first, second, third]);

        assert!(strip.set_hovered(first, true));
        assert!(!strip.set_hovered(first, true));
        // Enter the second tab before a late leave from the first: the stale
        // leave must not clear the tab under the pointer.
        assert!(strip.set_hovered(second, true));
        assert!(!strip.set_hovered(first, false));
        assert_eq!(strip.hovered, Some(second));

        strip.close(second, false, false);
        assert_eq!(strip.hovered, None);
        assert!(strip.set_hovered(third, true));
        strip.remove(third);
        assert_eq!(strip.hovered, None);
    }

    #[test]
    fn active_pill_snaps_on_active_close_hides_while_opening_and_tracks_left_fold() {
        let now = Instant::now();
        let first = 1.into();
        let second = 2.into();
        let third = 3.into();
        let snap = |w: Pixels| w;
        let mut strip = TabStripMotion::new([first, second, third]);
        for slot in &mut strip.slots {
            slot.face = Some(face());
        }

        // Settle on second tab, then close first tab (left neighbor): pill stays locked with zero lag.
        assert!(!strip.advance_pill(Some(second), now, false, &snap));
        strip.close(first, false, false);
        assert!(strip.advance(now, false));
        assert!(strip.advance(now + Duration::from_millis(24), false));
        assert!(!strip.advance_pill(Some(second), now + Duration::from_millis(24), false, &snap));
        let expected_left = f32::from(strip.slots[0].pitch(&snap));
        assert_eq!(strip.pill_bounds(), Some((expected_left, TAB_WIDTH)));
        assert!(!strip.advance(now + Duration::from_millis(200), false));
        assert!(!strip.advance_pill(Some(second), now + Duration::from_millis(200), false, &snap));
        assert_eq!(strip.pill_bounds(), Some((0., TAB_WIDTH)));

        // Closing active tab (second) snaps pill immediately to third (no boomerang).
        let t_close = now + Duration::from_millis(250);
        strip.close(second, true, false);
        assert!(strip.advance(t_close, false));
        assert!(!strip.advance_pill(Some(third), t_close, false, &snap));
        assert_eq!(strip.pill_bounds(), Some((TAB_PITCH, TAB_WIDTH)));

        // Opening a new active tab hides the pill until width finishes expanding.
        let fourth = 4.into();
        let t_open = now + Duration::from_millis(500);
        assert!(!strip.advance(t_open, false));
        strip.open(1, fourth, false);
        assert!(strip.advance(t_open, false));
        assert!(!strip.advance_pill(Some(fourth), t_open, false, &snap));
        assert_eq!(strip.pill_bounds(), None);
        assert!(!strip.advance(t_open + Duration::from_millis(250), false));
        assert!(!strip.advance_pill(
            Some(fourth),
            t_open + Duration::from_millis(250),
            false,
            &snap
        ));
        assert_eq!(strip.pill_bounds(), Some((TAB_PITCH, TAB_WIDTH)));

        // Switching tabs mid-left-fold still animates and settles onto the new slot.
        let fifth = 5.into();
        strip.open(2, fifth, true);
        strip.slots[0].face = Some(face());
        let t_fold = now + Duration::from_millis(800);
        strip.close(third, false, false);
        assert!(strip.advance(t_fold, false));
        assert!(strip.advance(t_fold + Duration::from_millis(24), false));
        assert!(strip.advance_pill(
            Some(fifth),
            t_fold + Duration::from_millis(24),
            false,
            &snap
        ));
        assert!(!strip.advance(t_fold + Duration::from_millis(300), false));
        assert!(!strip.advance_pill(
            Some(fifth),
            t_fold + Duration::from_millis(300),
            false,
            &snap
        ));
        assert_eq!(strip.pill_bounds(), Some((TAB_PITCH, TAB_WIDTH)));

        // Clearing active_id (e.g. empty strip) clears the pill without requesting frames.
        assert!(!strip.advance_pill(None, t_fold + Duration::from_millis(320), false, &snap));
        assert_eq!(strip.pill_bounds(), None);
    }
}

fn tab_face(
    id: (&'static str, EntityId),
    face: TabFace,
    paint_chrome: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    let (border, bg) = if paint_chrome {
        (
            t.c(if face.active {
                "tab.active.border"
            } else {
                "tab.border"
            }),
            t.c(if face.active {
                "tab.active.bg"
            } else {
                "tab.bg"
            }),
        )
    } else {
        (gpui::rgba(0x00000000), gpui::rgba(0x00000000))
    };
    div()
        .id(id)
        .h(px(28.))
        .w(px(TAB_WIDTH))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(t.c(if face.active {
            "text.primary"
        } else {
            "tab.fg"
        }))
        .when(face.active, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
        .child(
            div()
                .size(px(14.))
                .flex_shrink_0()
                .when_some(face.image, |d, image| d.child(img(image).size_full()))
                .when_some(face.icon_path, |d, path| {
                    d.child(svg().path(path).size_full().text_color(t.c("icon.default")))
                }),
        )
        .child(div().flex_1().truncate().child(face.label))
}

fn close_mark(t: Theme) -> gpui::Div {
    div()
        .size(px(18.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .child(
            svg()
                .path("icons/x.svg")
                .size(px(12.))
                .text_color(t.c("text.secondary")),
        )
}

fn live_tab_face(
    id: EntityId,
    face: TabFace,
    paint_chrome: bool,
    mode: ThemeMode,
    t: Theme,
    cx: &Context<Explorer>,
) -> gpui::Stateful<gpui::Div> {
    let owner = cx.weak_entity();
    let drag = TabDrag {
        id,
        label: face.label.clone(),
        mode,
    };
    tab_face(("tab", id), face, paint_chrome, t)
        .debug_selector(move || format!("tab-{id}"))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if this.tab_motion.set_hovered(id, *hovered) {
                cx.notify();
            }
        }))
        .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
        .on_drag(drag, move |drag, _, _, cx| {
            let _ = owner.update(cx, |this, cx| {
                this.dragging_tab = Some(drag.id);
                this.tab_menu = None;
                cx.notify();
            });
            cx.new(|_| drag.clone())
        })
        .on_mouse_down(
            gpui::MouseButton::Middle,
            cx.listener(move |this, _, w, cx| {
                cx.stop_propagation();
                if let Some(index) = this.tabs.iter().position(|tab| tab.entity_id() == id) {
                    this.close(index, w, cx);
                }
            }),
        )
        .on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.tab_menu = Some((id, event.position));
                cx.notify();
            }),
        )
        .cursor_pointer()
        .child(
            close_mark(t)
                .id(("close-tab", id))
                .hover(|s| s.bg(t.c("state.pressed")))
                .on_click(cx.listener(move |this, _, w, cx| {
                    cx.stop_propagation();
                    if let Some(index) = this.tabs.iter().position(|tab| tab.entity_id() == id) {
                        this.close(index, w, cx);
                    }
                })),
        )
        .on_click(cx.listener(move |this, _, w, cx| {
            if let Some(index) = this.tabs.iter().position(|tab| tab.entity_id() == id) {
                this.switch(index, w, cx);
            }
        }))
}
