use taffy::prelude::*;

use crate::config::{BarMode, Config};
use crate::system_info::SystemSnapshot;
use crate::windows_track::AppItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementKind {
    Start,
    App(usize),
    Separator,
    SystemTray,
    PinnedTray(usize),
    Volume,
    Network,
    Battery,
    Clock,
    ShowDesktop,
}

#[derive(Debug, Clone, Copy)]
pub struct LayoutItem {
    pub kind: ElementKind,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone)]
pub struct ComputedLayout {
    pub items: Vec<LayoutItem>,
    /// Ideal compact width in logical pixels (used in Floating mode)
    pub content_width: f32,
}

/// Computes compact flexbox layout using Taffy.
/// Returns hit-test rectangles for every visible element and the exact compact width.
pub fn compute_layout(
    cfg: &Config,
    apps: &[AppItem],
    pinned_tray_count: usize,
    sys: &SystemSnapshot,
    container_width: f32,
    container_height: f32,
) -> ComputedLayout {
    let mut tree: TaffyTree<ElementKind> = TaffyTree::new();
    let pad_x = 12.0_f32;
    let pad_y = 4.0_f32;
    let pad_right = if cfg.modules.show_desktop { 0.0_f32 } else { pad_x };
    let item_h = (container_height - pad_y * 2.0).clamp(20.0, (container_height - 6.0).max(20.0));
    let base_icon_w = (item_h + 2.0).clamp(26.0, 36.0);
    // Estimate right-side status width (including middle separator & right padding) so apps never overflow bar bounds
    let right_est = (if cfg.modules.system_tray && sys.tray_count > 0 { 28.0 } else { 0.0 })
        + pinned_tray_count as f32 * 28.0
        + if cfg.modules.volume && sys.volume.available { 32.0 } else { 0.0 }
        + if cfg.modules.network { 32.0 } else { 0.0 }
        + if cfg.modules.battery && sys.battery.is_some() { 54.0 } else { 0.0 }
        + if cfg.modules.clock { if cfg.clock_24h { 54.0 } else { 76.0 } } else { 0.0 }
        + if cfg.modules.show_desktop { 18.0 } else { 0.0 };
    let start_est = if cfg.modules.start { base_icon_w + 16.0 } else { 0.0 };
    let mid_sep_est = 12.0_f32;
    let avail_for_apps =
        (container_width - pad_x - pad_right - right_est - start_est - mid_sep_est - 8.0).max(48.0);
    let (icon_btn_w, gap) = if !apps.is_empty()
        && apps.len() as f32 * (base_icon_w + 4.0) > avail_for_apps
    {
        let g = if apps.len() > 16 { 1.0_f32 } else { 2.0_f32 };
        let gaps_total = (apps.len().saturating_sub(1)) as f32 * g;
        let per = ((avail_for_apps - gaps_total) / apps.len() as f32).floor();
        (per.clamp(16.0, base_icon_w), g)
    } else {
        (base_icon_w, 4.0_f32)
    };

    let mut left_children = Vec::new();
    let mut right_children = Vec::new();

    if cfg.modules.start {
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(base_icon_w),
                    height: length(item_h),
                },
                flex_shrink: 0.0,
                ..Default::default()
            },
            ElementKind::Start,
        ) {
            left_children.push(n);
        }
    }

    if cfg.modules.apps && !apps.is_empty() {
        if !left_children.is_empty() {
            if let Ok(sep) = tree.new_leaf_with_context(
                Style {
                    size: Size {
                        width: length(7.0_f32),
                        height: length(item_h),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                },
                ElementKind::Separator,
            ) {
                left_children.push(sep);
            }
        }
        for i in 0..apps.len() {
            if let Ok(n) = tree.new_leaf_with_context(
                Style {
                    size: Size {
                        width: length(icon_btn_w),
                        height: length(item_h),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                },
                ElementKind::App(i),
            ) {
                left_children.push(n);
            }
        }
    }

    // Right / Status modules
    // Auto-hide System Tray arrow when there are no active background apps
    if cfg.modules.system_tray && sys.tray_count > 0 {
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(26.0_f32),
                    height: length(item_h),
                },
                ..Default::default()
            },
            ElementKind::SystemTray,
        ) {
            right_children.push(n);
        }
    }

    // Pinned System Tray icons displayed directly on the main taskbar
    if cfg.modules.system_tray {
        for i in 0..pinned_tray_count {
            if let Ok(n) = tree.new_leaf_with_context(
                Style {
                    size: Size {
                        width: length(26.0_f32),
                        height: length(item_h),
                    },
                    ..Default::default()
                },
                ElementKind::PinnedTray(i),
            ) {
                right_children.push(n);
            }
        }
    }

    if cfg.modules.volume && sys.volume.available {
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(30.0_f32),
                    height: length(item_h),
                },
                ..Default::default()
            },
            ElementKind::Volume,
        ) {
            right_children.push(n);
        }
    }

    if cfg.modules.network {
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(30.0_f32),
                    height: length(item_h),
                },
                ..Default::default()
            },
            ElementKind::Network,
        ) {
            right_children.push(n);
        }
    }

    if cfg.modules.battery && sys.battery.is_some() {
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(52.0_f32),
                    height: length(item_h),
                },
                ..Default::default()
            },
            ElementKind::Battery,
        ) {
            right_children.push(n);
        }
    }

    if cfg.modules.clock {
        let clock_w = if cfg.clock_24h { 52.0_f32 } else { 74.0_f32 };
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(clock_w),
                    height: length(item_h),
                },
                ..Default::default()
            },
            ElementKind::Clock,
        ) {
            right_children.push(n);
        }
    }

    if cfg.modules.show_desktop {
        if let Ok(n) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(16.0_f32),
                    height: length(container_height),
                },
                ..Default::default()
            },
            ElementKind::ShowDesktop,
        ) {
            right_children.push(n);
        }
    }

    let mut root_children = Vec::new();

    if !left_children.is_empty() {
        if let Ok(left_group) = tree.new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                gap: Size {
                    width: length(gap),
                    height: length(0.0_f32),
                },
                ..Default::default()
            },
            &left_children,
        ) {
            root_children.push(left_group);
        }
    }

    if !left_children.is_empty() && !right_children.is_empty() {
        let sep_w = match cfg.mode {
            BarMode::Floating => 11.0_f32,
            BarMode::Edge => 12.0_f32,
        };
        if let Ok(mid_sep) = tree.new_leaf_with_context(
            Style {
                size: Size {
                    width: length(sep_w),
                    height: length(item_h),
                },
                ..Default::default()
            },
            ElementKind::Separator,
        ) {
            if cfg.compact_width {
                root_children.push(mid_sep);
            }
        }
    }

    if !right_children.is_empty() {
        if let Ok(right_group) = tree.new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                flex_shrink: 0.0,
                gap: Size {
                    width: length(2.0_f32),
                    height: length(0.0_f32),
                },
                ..Default::default()
            },
            &right_children,
        ) {
            root_children.push(right_group);
        }
    }

    let justify = if cfg.compact_width {
        JustifyContent::Center
    } else {
        JustifyContent::SpaceBetween
    };

    // First pass: measure natural compact content width
    let Ok(measure_root) = tree.new_with_children(
        Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::Center),
            justify_content: Some(justify),
            padding: Rect {
                left: length(pad_x),
                right: length(pad_right),
                top: length(pad_y),
                bottom: length(pad_y),
            },
            size: Size {
                width: auto(),
                height: length(container_height),
            },
            ..Default::default()
        },
        &root_children,
    ) else {
        return ComputedLayout {
            items: Vec::new(),
            content_width: 240.0,
        };
    };

    let _ = tree.compute_layout(measure_root, Size::MAX_CONTENT);
    let content_width = tree
        .layout(measure_root)
        .map(|l| l.size.width.ceil())
        .unwrap_or(240.0);

    // Second pass: lay out inside actual window width
    let _ = tree.set_style(
        measure_root,
        Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: Some(AlignItems::Center),
            justify_content: Some(justify),
            padding: Rect {
                left: length(pad_x),
                right: length(pad_right),
                top: length(pad_y),
                bottom: length(pad_y),
            },
            size: Size {
                width: length(container_width),
                height: length(container_height),
            },
            ..Default::default()
        },
    );
    let _ = tree.compute_layout(
        measure_root,
        Size {
            width: AvailableSpace::Definite(container_width),
            height: AvailableSpace::Definite(container_height),
        },
    );

    let mut items = Vec::new();
    collect_nodes(&tree, measure_root, 0.0, 0.0, &mut items);

    ComputedLayout {
        items,
        content_width,
    }
}

fn collect_nodes(
    tree: &TaffyTree<ElementKind>,
    node: NodeId,
    offset_x: f32,
    offset_y: f32,
    out: &mut Vec<LayoutItem>,
) {
    let Ok(layout) = tree.layout(node) else {
        return;
    };
    let x = offset_x + layout.location.x;
    let y = offset_y + layout.location.y;

    if let Some(&kind) = tree.get_node_context(node) {
        out.push(LayoutItem {
            kind,
            x,
            y,
            width: layout.size.width,
            height: layout.size.height,
        });
    }

    if let Ok(children) = tree.children(node) {
        for child in children {
            collect_nodes(tree, child, x, y, out);
        }
    }
}

/// Forgiving hit-test tolerance (logical px).
///
/// Items are 32 DIP tall inside a 40 DIP bar (4 DIP vertical padding) and separated by 2–4 DIP
/// gaps. Expanding the hit zone keeps the hover pill/tooltip stable when the pointer grazes an
/// item border, the bar's vertical padding, or the thin gap between adjacent items.
const HIT_SLOP_X: f32 = 2.5;
const HIT_SLOP_Y: f32 = 6.0;

pub fn hit_test(layout: &ComputedLayout, x: f32, y: f32) -> Option<ElementKind> {
    let mut best: Option<(ElementKind, f32)> = None;
    for item in &layout.items {
        if matches!(item.kind, ElementKind::Separator) {
            continue;
        }
        let dx = if x < item.x {
            item.x - x
        } else if x > item.x + item.width {
            x - (item.x + item.width)
        } else {
            0.0
        };
        let dy = if y < item.y {
            item.y - y
        } else if y > item.y + item.height {
            y - (item.y + item.height)
        } else {
            0.0
        };
        if dx <= HIT_SLOP_X && dy <= HIT_SLOP_Y {
            let dist = dx * dx + dy * dy;
            if best.is_none_or(|(_, bd)| dist < bd) {
                best = Some((item.kind, dist));
            }
        }
    }
    best.map(|(kind, _)| kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_info::{BatteryState, NetworkState, VolumeState};

    fn sample_sys(has_battery: bool, tray_count: usize) -> SystemSnapshot {
        SystemSnapshot {
            volume: VolumeState {
                percent: 50,
                muted: false,
                available: true,
            },
            network: NetworkState::Connected,
            battery: if has_battery {
                Some(BatteryState {
                    percent: 100,
                    charging: false,
                })
            } else {
                None
            },
            time_str: "14:35".to_string(),
            date_str: "18 dic 2026".to_string(),
            tray_count,
        }
    }

    fn sample_apps(n: usize) -> Vec<AppItem> {
        (0..n)
            .map(|i| AppItem {
                hwnd: None,
                all_hwnds: Vec::new(),
                title: format!("App {i}"),
                exe_path: String::new(),
                icon_key: format!("key_{i}"),
                is_active: i == 0,
                is_pinned: false,
            })
            .collect()
    }

    #[test]
    fn test_layout_battery_and_tray_autohide() {
        let cfg = Config::default();
        let no_tray = compute_layout(&cfg, &sample_apps(2), 0, &sample_sys(true, 0), 1200.0, 40.0);
        assert!(no_tray.items.iter().all(|i| i.kind != ElementKind::SystemTray));
        let bat = no_tray
            .items
            .iter()
            .find(|i| i.kind == ElementKind::Battery)
            .expect("battery should be present");
        assert!(bat.width >= 52.0);

        let with_tray =
            compute_layout(&cfg, &sample_apps(2), 0, &sample_sys(true, 3), 1200.0, 40.0);
        assert!(with_tray
            .items
            .iter()
            .any(|i| i.kind == ElementKind::SystemTray));
    }

    #[test]
    fn test_layout_overflow_clamps_app_width() {
        let cfg = Config::default();
        let apps = sample_apps(30);
        let lay = compute_layout(&cfg, &apps, 0, &sample_sys(false, 2), 600.0, 40.0);
        let app_widths: Vec<f32> = lay
            .items
            .iter()
            .filter(|i| matches!(i.kind, ElementKind::App(_)))
            .map(|i| i.width)
            .collect();
        assert_eq!(app_widths.len(), 30);
        assert!(app_widths.iter().all(|&w| (16.0..=36.0).contains(&w)));
    }

    #[test]
    fn test_layout_many_apps_stay_within_bar_bounds() {
        let cfg = Config::default();
        let apps = sample_apps(35);
        let cw = 1200.0;
        let ch = 36.0;
        let lay = compute_layout(&cfg, &apps, 0, &sample_sys(true, 4), cw, ch);
        for item in &lay.items {
            assert!(
                item.x >= 0.0 && item.x + item.width <= cw + 0.5,
                "item {:?} overflowed horizontally: x={} w={} (bar_w={})",
                item.kind,
                item.x,
                item.width,
                cw
            );
            assert!(
                item.y >= 0.0 && item.y + item.height <= ch + 0.5,
                "item {:?} overflowed vertically: y={} h={} (bar_h={})",
                item.kind,
                item.y,
                item.height,
                ch
            );
        }
    }

    #[test]
    fn test_hit_test_forgiving_at_padding_and_gaps() {
        let cfg = Config::default();
        let apps = sample_apps(2);
        let lay = compute_layout(&cfg, &apps, 0, &sample_sys(true, 0), 1200.0, 40.0);

        let net = lay
            .items
            .iter()
            .find(|i| i.kind == ElementKind::Network)
            .expect("network item");
        let net_cx = net.x + net.width * 0.5;
        // Bar vertical padding (items span y=4..36): hovering the top/bottom edge still counts.
        assert_eq!(hit_test(&lay, net_cx, 1.0), Some(ElementKind::Network));
        assert_eq!(hit_test(&lay, net_cx, 39.0), Some(ElementKind::Network));

        // 2 DIP gap between adjacent status items resolves to one of its neighbours.
        let vol = lay
            .items
            .iter()
            .find(|i| i.kind == ElementKind::Volume)
            .expect("volume item");
        let mid_gap_x = (vol.x + vol.width + net.x) * 0.5;
        let gap_hit = hit_test(&lay, mid_gap_x, 20.0);
        assert!(matches!(
            gap_hit,
            Some(ElementKind::Volume) | Some(ElementKind::Network)
        ));

        // The wide separator between Start and the first app stays a dead zone.
        let start = lay
            .items
            .iter()
            .find(|i| i.kind == ElementKind::Start)
            .expect("start item");
        let first_app = lay
            .items
            .iter()
            .find(|i| matches!(i.kind, ElementKind::App(_)))
            .expect("app item");
        let sep_mid = (start.x + start.width + first_app.x) * 0.5;
        assert_eq!(hit_test(&lay, sep_mid, 20.0), None);
    }
}
