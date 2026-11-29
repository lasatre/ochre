use rune::Icon;

macro_rules! icon {
    ($name:ident, $body:expr) => {
        pub(crate) static $name: Icon = Icon {
            name: concat!("ochre-", stringify!($name)),
            view: 24.0,
            body: concat!(r#"<g fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">"#, $body, "</g>"),
        };
    };
}

icon!(
    SIDEBAR,
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>"#
);
icon!(ARROW_LEFT, r#"<path d="m15 18-6-6 6-6"/>"#);
icon!(ARROW_RIGHT, r#"<path d="m9 18 6-6-6-6"/>"#);
icon!(
    SEARCH,
    r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/>"#
);
icon!(
    FOLDER_PLUS,
    r#"<path d="M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/><path d="M12 11v6m-3-3h6"/>"#
);
icon!(
    COMPOSE,
    r#"<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L8 18l-4 1 1-4Z"/>"#
);
icon!(
    SETTINGS,
    r#"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1-2.8 2.8-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.6v.2h-4V21a1.7 1.7 0 0 0-1-1.6 1.7 1.7 0 0 0-1.9.3l-.1.1L4.2 17l.1-.1a1.7 1.7 0 0 0 .3-1.9A1.7 1.7 0 0 0 3 14H3v-4h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.9L4.2 7 7 4.2l.1.1a1.7 1.7 0 0 0 1.9.3A1.7 1.7 0 0 0 10 3V3h4v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.9-.3l.1-.1L19.8 7l-.1.1a1.7 1.7 0 0 0-.3 1.9 1.7 1.7 0 0 0 1.6 1h.2v4H21a1.7 1.7 0 0 0-1.6 1Z"/>"#
);
icon!(
    PANEL,
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M15 4v16"/>"#
);
icon!(ARROW_UP, r#"<path d="M12 19V5m-5 5 5-5 5 5"/>"#);
icon!(
    PENCIL,
    r#"<path d="M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/><path d="m15 5 4 4"/>"#
);
icon!(
    STOP,
    r#"<rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" stroke="none"/>"#
);
icon!(CHEVRON_DOWN, r#"<path d="m6 9 6 6 6-6"/>"#);
icon!(CHEVRON_RIGHT, r#"<path d="m9 18 6-6-6-6"/>"#);
icon!(
    SUBAGENT,
    r#"<rect x="5" y="7" width="14" height="13" rx="2"/><path d="M12 3v4M8 12h.01M16 12h.01M9 16h6"/>"#
);
icon!(
    ALERT,
    r#"<path d="M10.3 3.7 2.6 17a2 2 0 0 0 1.7 3h15.4a2 2 0 0 0 1.7-3L13.7 3.7a2 2 0 0 0-3.4 0Z"/><path d="M12 9v4m0 4h.01"/>"#
);
icon!(
    MESSAGE,
    r#"<path d="M21 15a4 4 0 0 1-4 4H8l-5 3V7a4 4 0 0 1 4-4h10a4 4 0 0 1 4 4Z"/>"#
);
icon!(CLOSE, r#"<path d="m6 6 12 12M18 6 6 18"/>"#);
icon!(
    TERMINAL,
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3m6 0h4"/>"#
);
icon!(
    DIFF,
    r#"<path d="M8 3v18M8 7h8a4 4 0 0 1 4 4v10M8 17H6a3 3 0 0 1-3-3V3"/><path d="m16 18 4 4 4-4" transform="translate(-4 -1)"/>"#
);
icon!(
    FOLDER,
    r#"<path d="M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>"#
);
icon!(
    FILE,
    r#"<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><path d="M14 2v6h6"/>"#
);
icon!(
    ELLIPSIS,
    r#"<circle cx="5" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="19" cy="12" r="1.4" fill="currentColor" stroke="none"/>"#
);
icon!(
    ARCHIVE,
    r#"<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v11a1.5 1.5 0 0 0 1.5 1.5h11A1.5 1.5 0 0 0 19 19V8"/><path d="M10 12h4"/>"#
);
icon!(
    TRASH,
    r#"<path d="M4 7h16"/><path d="M10 11v6m4-6v6"/><path d="M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12"/><path d="M9 7V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v3"/>"#
);
icon!(
    EYE,
    r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z"/><circle cx="12" cy="12" r="3"/>"#
);
icon!(
    EYE_OFF,
    r#"<path d="M10.6 6A9.8 9.8 0 0 1 12 5.5c6 0 9.5 6.5 9.5 6.5a17.6 17.6 0 0 1-3.3 3.9M6.5 6.7A17.3 17.3 0 0 0 2.5 12S6 18.5 12 18.5a9.5 9.5 0 0 0 5.3-1.6"/><path d="m3 3 18 18"/><path d="M9.9 9.9a3 3 0 0 0 4.2 4.2"/>"#
);
icon!(
    COPY,
    r#"<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2"/>"#
);
icon!(
    UNARCHIVE,
    r#"<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v11a1.5 1.5 0 0 0 1.5 1.5h11A1.5 1.5 0 0 0 19 19V8"/><path d="M12 15V10m-2.5 2.5L12 10l2.5 2.5"/>"#
);
icon!(
    LINK,
    r#"<path d="M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7"/><path d="M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"/>"#
);
icon!(
    PALETTE,
    r#"<path d="M12 22a10 10 0 1 1 10-10c0 2.2-1.8 3-3.5 3H16a2 2 0 0 0-1.5 3.3A2 2 0 0 1 12 22Z"/><circle cx="7.5" cy="10.5" r="1"/><circle cx="12" cy="7.5" r="1"/><circle cx="16.5" cy="10.5" r="1"/>"#
);
icon!(
    CLAUDE,
    r#"<path d="M12 3v18M3 12h18M5.6 5.6l12.8 12.8M18.4 5.6 5.6 18.4M7.8 3.9l8.4 16.2M16.2 3.9 7.8 20.1M3.9 7.8l16.2 8.4M20.1 7.8 3.9 16.2" stroke-width="2.2"/>"#
);
icon!(
    OPENCODE,
    r#"<rect x="5" y="4" width="14" height="16" rx="1"/><rect x="9" y="8" width="6" height="8"/>"#
);
icon!(CHECK, r#"<path d="M20 6 9 17l-5-5"/>"#);
icon!(
    LOCK,
    r#"<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>"#
);
icon!(
    SHIELD_OFF,
    r#"<path d="m2 2 20 20"/><path d="M5 5a1 1 0 0 0-1 1v7c0 5 3.5 7.5 7.7 9a1 1 0 0 0 .6 0 13 13 0 0 0 4.4-2.8"/><path d="M9.3 3.5A13 13 0 0 0 11.4 2.2a1 1 0 0 1 1.2 0C14.9 4 17.5 5 19 5a1 1 0 0 1 1 1v7a9 9 0 0 1-.6 3.3"/>"#
);
icon!(
    LIST,
    r#"<path d="M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01"/>"#
);
icon!(BOLT, r#"<path d="M13 2 4 14h7l-1 8 9-12h-7Z"/>"#);
icon!(
    WORKFLOW,
    r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/><path d="M7 10v4a3 3 0 0 0 3 3h4"/>"#
);
icon!(CHEVRON_UP, r#"<path d="m18 15-6-6-6 6"/>"#);
icon!(
    PANEL_BOTTOM,
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 15h18"/>"#
);
icon!(
    GLOBE,
    r#"<circle cx="12" cy="12" r="10"/><path d="M2 12h20M12 2a15 15 0 0 1 0 20M12 2a15 15 0 0 0 0 20"/>"#
);
icon!(
    WRENCH,
    r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.8-3.8a6 6 0 0 1-7.9 7.9l-6.9 6.9a2.1 2.1 0 0 1-3-3l6.9-6.9a6 6 0 0 1 7.9-7.9Z"/>"#
);
icon!(
    HAMMER,
    r#"<path d="m15 12-8.4 8.4a2.1 2.1 0 0 1-3-3L12 9"/><path d="M17.6 15 22 10.6M20.9 11.7l-1.3-1.3a2 2 0 0 1-.6-1.4V7.9l-2.3-2.3a5 5 0 0 0-3.5-1.5H10l.9.8a6.6 6.6 0 0 1 2.1 4.8v1.6l2 2h1.2a2 2 0 0 1 1.4.6l1.3 1.3"/>"#
);
icon!(
    BRAIN,
    r#"<path d="M12 5a3 3 0 1 0-6 .1 4 4 0 0 0-2.5 5.8A4 4 0 0 0 6 18a4 4 0 0 0 6 1Z"/><path d="M12 5a3 3 0 1 1 6 .1 4 4 0 0 1 2.5 5.8A4 4 0 0 1 18 18a4 4 0 0 1-6 1Z"/><path d="M12 5v14"/>"#
);
icon!(
    CORNER_UP_RIGHT,
    r#"<path d="m15 14 5-5-5-5"/><path d="M4 20v-7a4 4 0 0 1 4-4h12"/>"#
);
icon!(
    LIST_PLUS,
    r#"<path d="M11 12H3M16 6H3M16 18H3M18 9v6M21 12h-6"/>"#
);
icon!(PLAY, r#"<path d="M6 4l14 8-14 8Z" fill="currentColor"/>"#);
icon!(
    BOOKMARK,
    r#"<path d="M19 21l-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2Z"/>"#
);
icon!(
    FILE_TEXT,
    r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4M10 9H8M16 13H8M16 17H8"/>"#
);
icon!(
    PAPERCLIP,
    r#"<path d="m21.4 11.6-8.9 8.9a6 6 0 0 1-8.5-8.5l9.6-9.6a4 4 0 0 1 5.7 5.7l-9.6 9.6a2 2 0 0 1-2.8-2.8l8.9-8.9"/>"#
);
icon!(
    GAUGE,
    r#"<path d="m12 14 4-4"/><path d="M3.3 19a10 10 0 1 1 17.4 0"/>"#
);
icon!(
    PANEL_TOP_RIGHT,
    r#"<rect x="3" y="3" width="18" height="18" rx="2"/><rect x="12" y="6" width="6" height="5" rx="1"/>"#
);
icon!(
    MINIMIZE,
    r#"<path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7"/>"#
);
icon!(
    ERASER,
    r#"<path d="m7 21-4.3-4.3a1 1 0 0 1 0-1.4l10-10a1 1 0 0 1 1.4 0l5.6 5.6a1 1 0 0 1 0 1.4L13 21"/><path d="M22 21H7M5 11l9 9"/>"#
);
icon!(
    PIN,
    r#"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>"#
);
icon!(
    CLOCK,
    r#"<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/>"#
);
