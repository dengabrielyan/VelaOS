//! Deterministic widget geometry for the browser client rectangle.

use rustos_console::Rect;

pub(crate) const TOOLBAR_H: usize = 44;
pub(crate) const FOOTER_H: usize = 22;
pub(crate) const PAGE_PAD_X: usize = 14;
pub(crate) const PAGE_PAD_Y: usize = 10;
pub(crate) const LINE_H: usize = 20;
pub(crate) const ADVANCE: i32 = 8;
pub(crate) const SCROLLBAR_W: usize = 6;

#[derive(Clone, Copy)]
pub(crate) struct Geometry {
    pub toolbar: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub address: Rect,
    pub go: Rect,
    pub download_btn: Rect,
    pub downloads_btn: Rect,
    pub content: Rect,
    pub footer: Rect,
    pub page: Rect,
    pub scrollbar: Rect,
    pub visible_rows: usize,
    pub cols: usize,
}

pub(crate) fn geometry(bounds: Rect) -> Geometry {
    let toolbar_h = TOOLBAR_H.min(bounds.h);
    let toolbar = Rect::new(bounds.x, bounds.y, bounds.w, toolbar_h);
    let remaining = bounds.h.saturating_sub(toolbar_h);
    let footer_h = if remaining >= 44 { FOOTER_H } else { 0 };
    let content_h = remaining.saturating_sub(footer_h);
    let content = Rect::new(bounds.x, bounds.y.saturating_add(toolbar_h), bounds.w, content_h);
    let footer = Rect::new(
        bounds.x,
        content.y.saturating_add(content.h),
        bounds.w,
        footer_h,
    );

    let button_h = 28.min(toolbar.h);
    let button_y = toolbar.y + toolbar.h.saturating_sub(button_h) / 2;
    let mut left = toolbar.x.saturating_add(6);
    let back = Rect::new(left, button_y, 26.min(toolbar.w), button_h);
    left = left.saturating_add(30);
    let forward = Rect::new(left, button_y, 26.min(toolbar.w), button_h);
    left = left.saturating_add(30);
    let reload_w = if toolbar.w >= 420 { 50 } else { 34 };
    let reload = Rect::new(left, button_y, reload_w, button_h);
    left = left.saturating_add(reload_w.saturating_add(4));

    let mut right = toolbar.right().saturating_sub(6);
    let list_w = 38.min(toolbar.w);
    let downloads_btn = Rect::new(right.saturating_sub(list_w), button_y, list_w, button_h);
    right = downloads_btn.x.saturating_sub(4);
    let get_w = 34.min(toolbar.w);
    let download_btn = Rect::new(right.saturating_sub(get_w), button_y, get_w, button_h);
    right = download_btn.x.saturating_sub(4);
    let go_w = 28.min(toolbar.w);
    let go = Rect::new(right.saturating_sub(go_w), button_y, go_w, button_h);
    right = go.x.saturating_sub(4);
    let address = Rect::new(
        left.min(right),
        button_y,
        right.saturating_sub(left),
        button_h,
    );

    let full_w = content.w;
    let full_h = content.h;
    let page_full = Rect::new(
        content.x.saturating_add(PAGE_PAD_X.min(full_w)),
        content.y.saturating_add(PAGE_PAD_Y.min(full_h)),
        full_w.saturating_sub((PAGE_PAD_X * 2).min(full_w)),
        full_h.saturating_sub((PAGE_PAD_Y * 2).min(full_h)),
    );
    let scrollbar = Rect::new(
        content.right().saturating_sub(SCROLLBAR_W.min(full_w)).saturating_sub(2),
        content.y.saturating_add(PAGE_PAD_Y.min(full_h)),
        SCROLLBAR_W.min(full_w),
        full_h.saturating_sub((PAGE_PAD_Y * 2).min(full_h)),
    );
    let page = Rect::new(
        page_full.x,
        page_full.y,
        page_full.w.saturating_sub(SCROLLBAR_W.saturating_add(4)),
        page_full.h,
    );
    let visible_rows = if page.h >= LINE_H { page.h / LINE_H } else { 0 };
    let cols = ((page.w / ADVANCE.max(1) as usize).max(1)) as usize;

    Geometry {
        toolbar,
        back,
        forward,
        reload,
        address,
        go,
        download_btn,
        downloads_btn,
        content,
        footer,
        page,
        scrollbar,
        visible_rows,
        cols,
    }
}

/// Retry button shown on an error page.
pub(crate) fn retry_button(g: Geometry) -> Rect {
    Rect::new(
        g.page.x,
        g.page.y.saturating_add(96.min(g.page.h)),
        76.min(g.page.w),
        26,
    )
}

/// Downloads manager overlay anchored inside the content area.
pub(crate) fn downloads_panel(g: Geometry, count: usize) -> Rect {
    if g.content.is_empty() || count == 0 {
        return Rect::default();
    }
    let width = g.content.w.saturating_sub(16).min(420);
    let height = 32usize
        .saturating_add(count.saturating_mul(44))
        .saturating_add(8)
        .min(g.content.h.saturating_sub(8));
    Rect::new(
        g.content.right().saturating_sub(width.saturating_add(8)),
        g.content.bottom().saturating_sub(height.saturating_add(8)),
        width,
        height,
    )
}

pub(crate) fn downloads_row(panel: Rect, index: usize) -> Rect {
    Rect::new(
        panel.x.saturating_add(8),
        panel.y.saturating_add(32 + index * 44),
        panel.w.saturating_sub(16),
        38,
    )
}

pub(crate) fn downloads_action_button(row: Rect) -> Rect {
    let w = 56.min(row.w);
    Rect::new(row.right().saturating_sub(w), row.y.saturating_add(5), w, 26)
}

pub(crate) fn contains(rect: Rect, x: i32, y: i32) -> bool {
    if rect.is_empty() || x < 0 || y < 0 {
        return false;
    }
    let (x, y) = (x as usize, y as usize);
    x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
}
