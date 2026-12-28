#![cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "the browser build has no voice pages")
)]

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
icon!(
    VOLUME_X,
    r#"<path d="M11 5 6 9H2v6h4l5 4V5Z"/><path d="m22 9-6 6"/><path d="m16 9 6 6"/>"#
);
icon!(
    VOLUME_2,
    r#"<path d="M11 5 6 9H2v6h4l5 4V5Z"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/>"#
);
icon!(ARROW_LEFT, r#"<path d="m15 18-6-6 6-6"/>"#);
icon!(ARROW_RIGHT, r#"<path d="m9 18 6-6-6-6"/>"#);
// lucide package
icon!(
    PACKAGE,
    r#"<path d="M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z"/><path d="M12 22V12"/><polyline points="3.29 7 12 12 20.71 7"/><path d="m7.5 4.27 9 5.15"/>"#
);
// lucide inbox
icon!(
    INBOX,
    r#"<polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/>"#
);
// lucide alarm-clock
icon!(
    ALARM_CLOCK,
    r#"<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2 2"/><path d="M5 3 2 6"/><path d="m22 6-3-3"/><path d="M6.38 18.7 4 21"/><path d="M17.64 18.67 20 21"/>"#
);
// lucide calendar-clock
icon!(
    CALENDAR_CLOCK,
    r#"<path d="M16 14v2.2l1.6 1"/><path d="M16 2v4"/><path d="M21 7.5V6a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h3.5"/><path d="M3 10h5"/><path d="M8 2v4"/><circle cx="16" cy="16" r="6"/>"#
);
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
icon!(CHEVRON_LEFT, r#"<path d="m15 18-6-6 6-6"/>"#);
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
// A window's own buttons, on Linux.
#[cfg(target_os = "linux")]
icon!(WINDOW_MINIMIZE, r#"<path d="M6 12h12"/>"#);
#[cfg(target_os = "linux")]
icon!(
    WINDOW_MAXIMIZE,
    r#"<rect x="6" y="6" width="12" height="12" rx="1.5"/>"#
);
#[cfg(target_os = "linux")]
icon!(
    WINDOW_RESTORE,
    r#"<rect x="5" y="9" width="10" height="10" rx="1.5"/><path d="M9 9V6.500A1.500 1.500 0 0 1 10.500 5h7A1.500 1.500 0 0 1 19 6.500v7a1.500 1.500 0 0 1-1.500 1.500H15"/>"#
);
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
// lucide folder-open: T3's "Open logs folder".
icon!(
    FOLDER_OPEN,
    r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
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
    PAINTBRUSH,
    r#"<path d="m14.622 17.897-10.68-2.913"/><path d="M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z"/><path d="M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15"/>"#
);
icon!(
    PEN_LINE,
    r#"<path d="M13 21h8"/><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/>"#
);
icon!(
    UPLOAD,
    r#"<path d="M12 3v12"/><path d="m17 8-5-5-5 5"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>"#
);
icon!(
    MAXIMIZE,
    r#"<path d="M15 3h6v6"/><path d="m21 3-7 7"/><path d="m3 21 7-7"/><path d="M9 21H3v-6"/>"#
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
    LINK_2,
    r#"<path d="M9 17H7A5 5 0 0 1 7 7h2"/><path d="M15 7h2a5 5 0 1 1 0 10h-2"/><line x1="8" x2="16" y1="12" y2="12"/>"#
);
icon!(
    UNLINK_2,
    r#"<path d="M15 7h2a5 5 0 0 1 0 10h-2m-6 0H7A5 5 0 0 1 7 7h2"/>"#
);
icon!(
    PALETTE,
    r#"<path d="M12 22a10 10 0 1 1 10-10c0 2.2-1.8 3-3.5 3H16a2 2 0 0 0-1.5 3.3A2 2 0 0 1 12 22Z"/><circle cx="7.5" cy="10.5" r="1"/><circle cx="12" cy="7.5" r="1"/><circle cx="16.5" cy="10.5" r="1"/>"#
);
// Brand marks copied from T3: Claude (`Icons.tsx` `ClaudeAI`) and OpenCode (the ACP registry's
// `opencode.svg`), filled in the glyph colour.
macro_rules! brand {
    ($name:ident, $view:expr, $body:expr) => {
        pub(crate) static $name: Icon = Icon {
            name: concat!("ochre-brand-", stringify!($name)),
            view: $view,
            body: concat!(r#"<g fill="currentColor" stroke="none">"#, $body, "</g>"),
        };
    };
}
brand!(
    CLAUDE,
    257.0,
    r#"<path d="m50.228 170.321 50.357-28.257.843-2.463-.843-1.361h-2.462l-8.426-.518-28.775-.778-24.952-1.037-24.175-1.296-6.092-1.297L0 125.796l.583-3.759 5.12-3.434 7.324.648 16.202 1.101 24.304 1.685 17.629 1.037 26.118 2.722h4.148l.583-1.685-1.426-1.037-1.101-1.037-25.147-17.045-27.22-18.017-14.258-10.37-7.713-5.25-3.888-4.925-1.685-10.758 7-7.713 9.397.649 2.398.648 9.527 7.323 20.35 15.75L94.817 91.9l3.889 3.24 1.555-1.102.195-.777-1.75-2.917-14.453-26.118-15.425-26.572-6.87-11.018-1.814-6.61c-.648-2.723-1.102-4.991-1.102-7.778l7.972-10.823L71.42 0 82.05 1.426l4.472 3.888 6.61 15.101 10.694 23.786 16.591 32.34 4.861 9.592 2.592 8.879.973 2.722h1.685v-1.556l1.36-18.211 2.528-22.36 2.463-28.776.843-8.1 4.018-9.722 7.971-5.25 6.222 2.981 5.12 7.324-.713 4.73-3.046 19.768-5.962 30.98-3.889 20.739h2.268l2.593-2.593 10.499-13.934 17.628-22.036 7.778-8.749 9.073-9.657 5.833-4.601h11.018l8.1 12.055-3.628 12.443-11.342 14.388-9.398 12.184-13.48 18.147-8.426 14.518.778 1.166 2.01-.194 30.46-6.481 16.462-2.982 19.637-3.37 8.88 4.148.971 4.213-3.5 8.62-20.998 5.184-24.628 4.926-36.682 8.685-.454.324.519.648 16.526 1.555 7.065.389h17.304l32.21 2.398 8.426 5.574 5.055 6.805-.843 5.184-12.962 6.611-17.498-4.148-40.83-9.721-14-3.5h-1.944v1.167l11.666 11.406 21.387 19.314 26.767 24.887 1.36 6.157-3.434 4.86-3.63-.518-23.526-17.693-9.073-7.972-20.545-17.304h-1.36v1.814l4.73 6.935 25.017 37.59 1.296 11.536-1.814 3.76-6.481 2.268-7.13-1.297-14.647-20.544-15.1-23.138-12.185-20.739-1.49.843-7.194 77.448-3.37 3.953-7.778 2.981-6.48-4.925-3.436-7.972 3.435-15.749 4.148-20.544 3.37-16.333 3.046-20.285 1.815-6.74-.13-.454-1.49.194-15.295 20.999-23.267 31.433-18.406 19.702-4.407 1.75-7.648-3.954.713-7.064 4.277-6.286 25.47-32.405 15.36-20.092 9.917-11.6-.065-1.686h-.583L44.07 198.125l-12.055 1.555-5.185-4.86.648-7.972 2.463-2.593 20.35-13.999-.064.065Z"/>"#
);
brand!(
    OPENCODE,
    16.0,
    r#"<path fill-rule="evenodd" clip-rule="evenodd" d="M13 14H3V2H13V14ZM10.5 4.4H5.5V11.6H10.5V4.4Z"/>"#
);
// T3 Pi mark (provider-pi client.ts, viewBox 165.29 165.29 469.43 469.43), moved to the
// origin.
brand!(
    PI,
    469.43,
    r#"<g transform="translate(-165.29 -165.29)"><path fill-rule="evenodd" d="M165.29 165.29H517.36V400H400V517.36H282.65V634.72H165.29ZM282.65 282.65V400H400V282.65Z"/><path d="M517.36 400H634.72V634.72H517.36Z"/></g>"#
);
/// T3's Muse Code mark (`provider-muse/src/client.ts`, viewBox 287.56 x 191), centred in a square,
/// with its gradients traced to the flat blues they run between since icons here draw flat colours.
pub(crate) static MUSE: Icon = Icon {
    name: "ochre-brand-MUSE",
    view: 287.56,
    body: r##"<g transform="translate(0 48.28)"><path fill="#0081fb" d="m31.06,125.96c0,10.98 2.41,19.41 5.56,24.51 4.13,6.68 10.29,9.51 16.57,9.51 8.1,0 15.51-2.01 29.79-21.76 11.44-15.83 24.92-38.05 33.99-51.98l15.36-23.6c10.67-16.39 23.02-34.61 37.18-46.96 11.56-10.08 24.03-15.68 36.58-15.68 21.07,0 41.14,12.21 56.5,35.11 16.81,25.08 24.97,56.67 24.97,89.27 0,19.38-3.82,33.62-10.32,44.87-6.28,10.88-18.52,21.75-39.11,21.75l0-31.02c17.63,0 22.03-16.2 22.03-34.74 0-26.42-6.16-55.74-19.73-76.69-9.63-14.86-22.11-23.94-35.84-23.94-14.85,0-26.8,11.2-40.23,31.17-7.14,10.61-14.47,23.54-22.7,38.13l-9.06,16.05c-18.2,32.27-22.81,39.62-31.91,51.75-15.95,21.24-29.57,29.29-47.5,29.29-21.27,0-34.72-9.21-43.05-23.09-6.8-11.31-10.14-26.15-10.14-43.06z"/><path fill="#0073ee" d="m24.49,37.3c14.24-21.95 34.79-37.3 58.36-37.3 13.65,0 27.22,4.04 41.39,15.61 15.5,12.65 32.02,33.48 52.63,67.81l7.39,12.32c17.84,29.72 27.99,45.01 33.93,52.22 7.64,9.26 12.99,12.02 19.94,12.02 17.63,0 22.03-16.2 22.03-34.74l27.4-.86c0,19.38-3.82,33.62-10.32,44.87-6.28,10.88-18.52,21.75-39.11,21.75-12.8,0-24.14-2.78-36.68-14.61-9.64-9.08-20.91-25.21-29.58-39.71l-25.79-43.08c-12.94-21.62-24.81-37.74-31.68-45.04-7.39-7.85-16.89-17.33-32.05-17.33-12.27,0-22.69,8.61-31.41,21.78z"/><path fill="#0073ee" d="m82.35,31.23c-12.27,0-22.69,8.61-31.41,21.78-12.33,18.61-19.88,46.33-19.88,72.95 0,10.98 2.41,19.41 5.56,24.51l-26.48,17.44c-6.8-11.31-10.14-26.15-10.14-43.06 0-30.75 8.44-62.8 24.49-87.55 14.24-21.95 34.79-37.3 58.36-37.3z"/></g>"##,
};
/// T3's `KiroIcon` (`Icons.tsx`), in its own colours.
pub(crate) static KIRO: Icon = Icon {
    name: "ochre-brand-KIRO",
    view: 1200.0,
    body: r##"<rect width="1200" height="1200" rx="260" fill="#9046FF"/><path d="M398.554 818.914C316.315 1001.03 491.477 1046.74 620.672 940.156C658.687 1059.66 801.052 970.473 852.234 877.795C964.787 673.567 919.318 465.357 907.64 422.374C827.637 129.443 427.623 128.946 358.8 423.865C342.651 475.544 342.402 534.18 333.458 595.051C328.986 625.86 325.507 645.488 313.83 677.785C306.873 696.424 297.68 712.819 282.773 740.645C259.915 783.881 269.604 867.113 387.87 823.883L399.051 818.914H398.554Z" fill="#fff"/><path d="M636.123 549.353C603.328 549.353 598.359 510.097 598.359 486.742C598.359 465.623 602.086 448.977 609.293 438.293C615.504 428.852 624.697 424.131 636.123 424.131C647.555 424.131 657.492 428.852 664.447 438.541C672.398 449.474 676.623 466.12 676.623 486.742C676.623 525.998 661.471 549.353 636.375 549.353H636.123Z" fill="#000"/><path d="M771.24 549.353C738.445 549.353 733.477 510.097 733.477 486.742C733.477 465.623 737.203 448.977 744.41 438.293C750.621 428.852 759.814 424.131 771.24 424.131C782.672 424.131 792.609 428.852 799.564 438.541C807.516 449.474 811.74 466.12 811.74 486.742C811.74 525.998 796.588 549.353 771.492 549.353H771.24Z" fill="#000"/>"##,
};
/// T3's `AntigravityIcon` (`Icons.tsx`, a gradient arch), traced into coloured strips since icons
/// here draw flat colours.
pub(crate) static ANTIGRAVITY: Icon = Icon {
    name: "ochre-brand-ANTIGRAVITY",
    view: 48.0,
    body: r##"<rect x="20" y="2" width="1" height="1" fill="#f0a830" fill-opacity="0.25"/><rect x="21" y="2" width="1" height="1" fill="#f0a830" fill-opacity="0.50"/><rect x="22" y="2" width="1" height="1" fill="#f09030" fill-opacity="0.75"/><rect x="23" y="2" width="1" height="1" fill="#f09030"/><rect x="24" y="2" width="1" height="1" fill="#f07830"/><rect x="25" y="2" width="1" height="1" fill="#f07830" fill-opacity="0.75"/><rect x="26" y="2" width="1" height="1" fill="#f06030" fill-opacity="0.50"/><rect x="27" y="2" width="1" height="1" fill="#f06030" fill-opacity="0.25"/><rect x="19" y="3" width="1" height="1" fill="#d8a830" fill-opacity="0.50"/><rect x="20" y="3" width="2" height="1" fill="#f0a830"/><rect x="22" y="3" width="2" height="1" fill="#f09030"/><rect x="24" y="3" width="2" height="1" fill="#f07830"/><rect x="26" y="3" width="2" height="1" fill="#f06030"/><rect x="28" y="3" width="1" height="1" fill="#f06030" fill-opacity="0.75"/><rect x="18" y="4" width="1" height="1" fill="#d8c030" fill-opacity="0.75"/><rect x="19" y="4" width="1" height="1" fill="#d8c030"/><rect x="20" y="4" width="2" height="1" fill="#d8a830"/><rect x="22" y="4" width="2" height="1" fill="#d89030"/><rect x="24" y="4" width="2" height="1" fill="#f07830"/><rect x="26" y="4" width="3" height="1" fill="#f06030"/><rect x="29" y="4" width="1" height="1" fill="#f06030" fill-opacity="0.75"/><rect x="17" y="5" width="1" height="1" fill="#c0c030" fill-opacity="0.75"/><rect x="18" y="5" width="1" height="1" fill="#d8c030"/><rect x="19" y="5" width="1" height="1" fill="#c0a830"/><rect x="20" y="5" width="2" height="1" fill="#d8a830"/><rect x="22" y="5" width="2" height="1" fill="#d89030"/><rect x="24" y="5" width="1" height="1" fill="#d87830"/><rect x="25" y="5" width="2" height="1" fill="#f07830"/><rect x="27" y="5" width="3" height="1" fill="#f06030"/><rect x="30" y="5" width="1" height="1" fill="#f04830" fill-opacity="0.75"/><rect x="16" y="6" width="1" height="1" fill="#c0c030" fill-opacity="0.50"/><rect x="17" y="6" width="1" height="1" fill="#c0c048"/><rect x="18" y="6" width="1" height="1" fill="#c0c030"/><rect x="19" y="6" width="3" height="1" fill="#c0a830"/><rect x="22" y="6" width="2" height="1" fill="#d89030"/><rect x="24" y="6" width="2" height="1" fill="#d87830"/><rect x="26" y="6" width="1" height="1" fill="#f07830"/><rect x="27" y="6" width="3" height="1" fill="#f06030"/><rect x="30" y="6" width="1" height="1" fill="#f06048"/><rect x="31" y="6" width="1" height="1" fill="#f04830" fill-opacity="0.50"/><rect x="15" y="7" width="1" height="1" fill="#a8c048" fill-opacity="0.25"/><rect x="16" y="7" width="3" height="1" fill="#a8c048"/><rect x="19" y="7" width="3" height="1" fill="#c0a848"/><rect x="22" y="7" width="2" height="1" fill="#c09048"/><rect x="24" y="7" width="3" height="1" fill="#d87848"/><rect x="27" y="7" width="1" height="1" fill="#d86048"/><rect x="28" y="7" width="3" height="1" fill="#f06048"/><rect x="31" y="7" width="1" height="1" fill="#f04848"/><rect x="32" y="7" width="1" height="1" fill="#f04848" fill-opacity="0.25"/><rect x="15" y="8" width="1" height="1" fill="#a8c048" fill-opacity="0.75"/><rect x="16" y="8" width="3" height="1" fill="#a8c048"/><rect x="19" y="8" width="3" height="1" fill="#a8a848"/><rect x="22" y="8" width="3" height="1" fill="#c09048"/><rect x="25" y="8" width="1" height="1" fill="#c07848"/><rect x="26" y="8" width="1" height="1" fill="#d87848"/><rect x="27" y="8" width="2" height="1" fill="#d86048"/><rect x="29" y="8" width="2" height="1" fill="#f06048"/><rect x="31" y="8" width="1" height="1" fill="#f04848"/><rect x="32" y="8" width="1" height="1" fill="#f04848" fill-opacity="0.75"/><rect x="14" y="9" width="1" height="1" fill="#90c048" fill-opacity="0.25"/><rect x="15" y="9" width="1" height="1" fill="#a8c048"/><rect x="16" y="9" width="2" height="1" fill="#90c048"/><rect x="18" y="9" width="1" height="1" fill="#90c060"/><rect x="19" y="9" width="1" height="1" fill="#90a860"/><rect x="20" y="9" width="2" height="1" fill="#a8a860"/><rect x="22" y="9" width="2" height="1" fill="#a89060"/><rect x="24" y="9" width="1" height="1" fill="#c09060"/><rect x="25" y="9" width="2" height="1" fill="#c07848"/><rect x="27" y="9" width="1" height="1" fill="#d87848"/><rect x="28" y="9" width="3" height="1" fill="#d86048"/><rect x="31" y="9" width="1" height="1" fill="#f06048"/><rect x="32" y="9" width="1" height="1" fill="#f04848"/><rect x="33" y="9" width="1" height="1" fill="#f04848" fill-opacity="0.25"/><rect x="14" y="10" width="1" height="1" fill="#90c060" fill-opacity="0.50"/><rect x="15" y="10" width="3" height="1" fill="#90c060"/><rect x="18" y="10" width="3" height="1" fill="#90a860"/><rect x="21" y="10" width="1" height="1" fill="#90a860"/><rect x="22" y="10" width="1" height="1" fill="#909060"/><rect x="23" y="10" width="2" height="1" fill="#a89060"/><rect x="25" y="10" width="1" height="1" fill="#a87860"/><rect x="26" y="10" width="2" height="1" fill="#c07860"/><rect x="28" y="10" width="1" height="1" fill="#d86060"/><rect x="29" y="10" width="3" height="1" fill="#d86048"/><rect x="32" y="10" width="1" height="1" fill="#f04848"/><rect x="33" y="10" width="1" height="1" fill="#f04848" fill-opacity="0.75"/><rect x="14" y="11" width="3" height="1" fill="#90c060"/><rect x="17" y="11" width="1" height="1" fill="#78c060"/><rect x="18" y="11" width="2" height="1" fill="#78a860"/><rect x="20" y="11" width="1" height="1" fill="#78a878"/><rect x="21" y="11" width="1" height="1" fill="#90a878"/><rect x="22" y="11" width="3" height="1" fill="#909078"/><rect x="25" y="11" width="2" height="1" fill="#a87860"/><rect x="27" y="11" width="1" height="1" fill="#c07860"/><rect x="28" y="11" width="1" height="1" fill="#c06060"/><rect x="29" y="11" width="1" height="1" fill="#c06060"/><rect x="30" y="11" width="2" height="1" fill="#d86060"/><rect x="32" y="11" width="1" height="1" fill="#d86048"/><rect x="33" y="11" width="1" height="1" fill="#f04848"/><rect x="13" y="12" width="1" height="1" fill="#90c060" fill-opacity="0.50"/><rect x="14" y="12" width="1" height="1" fill="#90c060"/><rect x="15" y="12" width="1" height="1" fill="#78c060"/><rect x="16" y="12" width="1" height="1" fill="#78c078"/><rect x="17" y="12" width="4" height="1" fill="#78a878"/><rect x="21" y="12" width="1" height="1" fill="#78a878"/><rect x="22" y="12" width="1" height="1" fill="#789078"/><rect x="23" y="12" width="2" height="1" fill="#909078"/><rect x="25" y="12" width="1" height="1" fill="#907878"/><rect x="26" y="12" width="2" height="1" fill="#a87878"/><rect x="28" y="12" width="1" height="1" fill="#c07878"/><rect x="29" y="12" width="1" height="1" fill="#c06060"/><rect x="30" y="12" width="1" height="1" fill="#c06060"/><rect x="31" y="12" width="3" height="1" fill="#d86060"/><rect x="34" y="12" width="1" height="1" fill="#d84848" fill-opacity="0.50"/><rect x="13" y="13" width="1" height="1" fill="#78c060" fill-opacity="0.75"/><rect x="14" y="13" width="3" height="1" fill="#78c078"/><rect x="17" y="13" width="2" height="1" fill="#60a878"/><rect x="19" y="13" width="2" height="1" fill="#60a890"/><rect x="21" y="13" width="1" height="1" fill="#609090"/><rect x="22" y="13" width="3" height="1" fill="#789090"/><rect x="25" y="13" width="1" height="1" fill="#909090" fill-opacity="0.75"/><rect x="26" y="13" width="1" height="1" fill="#907890" fill-opacity="0.75"/><rect x="27" y="13" width="2" height="1" fill="#a87878"/><rect x="29" y="13" width="1" height="1" fill="#a86078"/><rect x="30" y="13" width="1" height="1" fill="#c06078"/><rect x="31" y="13" width="1" height="1" fill="#c06060"/><rect x="32" y="13" width="2" height="1" fill="#d86060"/><rect x="34" y="13" width="1" height="1" fill="#d86060" fill-opacity="0.75"/><rect x="13" y="14" width="2" height="1" fill="#78c078"/><rect x="15" y="14" width="1" height="1" fill="#60c078"/><rect x="16" y="14" width="1" height="1" fill="#60a878"/><rect x="17" y="14" width="4" height="1" fill="#60a890"/><rect x="21" y="14" width="3" height="1" fill="#609090"/><rect x="24" y="14" width="1" height="1" fill="#789090"/><rect x="25" y="14" width="1" height="1" fill="#789090" fill-opacity="0.75"/><rect x="26" y="14" width="2" height="1" fill="#907890" fill-opacity="0.75"/><rect x="28" y="14" width="1" height="1" fill="#907890"/><rect x="29" y="14" width="1" height="1" fill="#a87890"/><rect x="30" y="14" width="1" height="1" fill="#a86078"/><rect x="31" y="14" width="2" height="1" fill="#c06078"/><rect x="33" y="14" width="1" height="1" fill="#c06060"/><rect x="34" y="14" width="1" height="1" fill="#d86060"/><rect x="35" y="14" width="1" height="1" fill="#d86060" fill-opacity="0.25"/><rect x="12" y="15" width="1" height="1" fill="#78c078" fill-opacity="0.50"/><rect x="13" y="15" width="1" height="1" fill="#78c078"/><rect x="14" y="15" width="1" height="1" fill="#60c078"/><rect x="15" y="15" width="4" height="1" fill="#60a890"/><rect x="19" y="15" width="1" height="1" fill="#48a8a8"/><rect x="20" y="15" width="1" height="1" fill="#6090a8"/><rect x="21" y="15" width="4" height="1" fill="#6090a8"/><rect x="25" y="15" width="1" height="1" fill="#7890a8" fill-opacity="0.75"/><rect x="26" y="15" width="1" height="1" fill="#7878a8" fill-opacity="0.75"/><rect x="27" y="15" width="1" height="1" fill="#7878a8"/><rect x="28" y="15" width="2" height="1" fill="#907890"/><rect x="30" y="15" width="1" height="1" fill="#a87890"/><rect x="31" y="15" width="1" height="1" fill="#a86090"/><rect x="32" y="15" width="3" height="1" fill="#c06078"/><rect x="35" y="15" width="1" height="1" fill="#d86060" fill-opacity="0.50"/><rect x="12" y="16" width="1" height="1" fill="#60c078" fill-opacity="0.75"/><rect x="13" y="16" width="2" height="1" fill="#60c090"/><rect x="15" y="16" width="2" height="1" fill="#60a890"/><rect x="17" y="16" width="3" height="1" fill="#48a8a8"/><rect x="20" y="16" width="1" height="1" fill="#4890a8"/><rect x="21" y="16" width="1" height="1" fill="#4890c0"/><rect x="22" y="16" width="2" height="1" fill="#4890c0"/><rect x="24" y="16" width="2" height="1" fill="#6090c0"/><rect x="26" y="16" width="1" height="1" fill="#6078a8"/><rect x="27" y="16" width="2" height="1" fill="#7878a8"/><rect x="29" y="16" width="1" height="1" fill="#9078a8"/><rect x="30" y="16" width="1" height="1" fill="#907890"/><rect x="31" y="16" width="3" height="1" fill="#a86090"/><rect x="34" y="16" width="1" height="1" fill="#c06078"/><rect x="35" y="16" width="1" height="1" fill="#c06078" fill-opacity="0.75"/><rect x="12" y="17" width="1" height="1" fill="#60c078"/><rect x="13" y="17" width="2" height="1" fill="#60a890"/><rect x="15" y="17" width="1" height="1" fill="#48a890"/><rect x="16" y="17" width="3" height="1" fill="#48a8a8"/><rect x="19" y="17" width="4" height="1" fill="#4890c0"/><rect x="23" y="17" width="2" height="1" fill="#4890c0"/><rect x="25" y="17" width="2" height="1" fill="#6090c0"/><rect x="27" y="17" width="1" height="1" fill="#6078c0"/><rect x="28" y="17" width="1" height="1" fill="#7878c0"/><rect x="29" y="17" width="1" height="1" fill="#7878a8"/><rect x="30" y="17" width="1" height="1" fill="#9078a8"/><rect x="31" y="17" width="1" height="1" fill="#9078a8"/><rect x="32" y="17" width="1" height="1" fill="#a878a8"/><rect x="33" y="17" width="2" height="1" fill="#a86090"/><rect x="35" y="17" width="1" height="1" fill="#c06090"/><rect x="11" y="18" width="1" height="1" fill="#60c090" fill-opacity="0.25"/><rect x="12" y="18" width="1" height="1" fill="#60c090"/><rect x="13" y="18" width="1" height="1" fill="#60a890"/><rect x="14" y="18" width="3" height="1" fill="#48a8a8"/><rect x="17" y="18" width="1" height="1" fill="#48a8c0"/><rect x="18" y="18" width="4" height="1" fill="#4890c0"/><rect x="22" y="18" width="3" height="1" fill="#4890d8"/><rect x="25" y="18" width="1" height="1" fill="#4890d8"/><rect x="26" y="18" width="1" height="1" fill="#6090d8"/><rect x="27" y="18" width="2" height="1" fill="#6078c0"/><rect x="29" y="18" width="1" height="1" fill="#7878c0"/><rect x="30" y="18" width="1" height="1" fill="#7878c0"/><rect x="31" y="18" width="3" height="1" fill="#9078a8"/><rect x="34" y="18" width="2" height="1" fill="#a86090"/><rect x="36" y="18" width="1" height="1" fill="#c06090" fill-opacity="0.25"/><rect x="11" y="19" width="1" height="1" fill="#60a890" fill-opacity="0.50"/><rect x="12" y="19" width="1" height="1" fill="#60c0a8"/><rect x="13" y="19" width="3" height="1" fill="#48a8a8"/><rect x="16" y="19" width="1" height="1" fill="#48a8c0"/><rect x="17" y="19" width="1" height="1" fill="#4890c0"/><rect x="18" y="19" width="2" height="1" fill="#3090c0"/><rect x="20" y="19" width="2" height="1" fill="#3090d8"/><rect x="22" y="19" width="5" height="1" fill="#4890d8"/><rect x="27" y="19" width="3" height="1" fill="#6078d8"/><rect x="30" y="19" width="2" height="1" fill="#7878c0"/><rect x="32" y="19" width="1" height="1" fill="#9078c0"/><rect x="33" y="19" width="2" height="1" fill="#9078a8"/><rect x="35" y="19" width="1" height="1" fill="#a878a8"/><rect x="36" y="19" width="1" height="1" fill="#a860a8" fill-opacity="0.50"/><rect x="11" y="20" width="1" height="1" fill="#48a890" fill-opacity="0.75"/><rect x="12" y="20" width="3" height="1" fill="#48a8a8"/><rect x="15" y="20" width="2" height="1" fill="#48a8c0"/><rect x="17" y="20" width="1" height="1" fill="#3090c0"/><rect x="18" y="20" width="6" height="1" fill="#3090d8"/><rect x="24" y="20" width="4" height="1" fill="#4890d8"/><rect x="28" y="20" width="3" height="1" fill="#6078d8"/><rect x="31" y="20" width="3" height="1" fill="#7878c0"/><rect x="34" y="20" width="1" height="1" fill="#9078c0"/><rect x="35" y="20" width="1" height="1" fill="#9078a8"/><rect x="36" y="20" width="1" height="1" fill="#a878a8" fill-opacity="0.75"/><rect x="10" y="21" width="1" height="1" fill="#48a890" fill-opacity="0.25"/><rect x="11" y="21" width="2" height="1" fill="#48a8a8"/><rect x="13" y="21" width="2" height="1" fill="#48a8c0"/><rect x="15" y="21" width="2" height="1" fill="#3090c0"/><rect x="17" y="21" width="4" height="1" fill="#3090d8"/><rect x="21" y="21" width="4" height="1" fill="#3090f0"/><rect x="25" y="21" width="3" height="1" fill="#4890f0"/><rect x="28" y="21" width="1" height="1" fill="#4878f0"/><rect x="29" y="21" width="3" height="1" fill="#6078d8"/><rect x="32" y="21" width="1" height="1" fill="#7878d8"/><rect x="33" y="21" width="2" height="1" fill="#7878c0"/><rect x="35" y="21" width="2" height="1" fill="#9078c0"/><rect x="37" y="21" width="1" height="1" fill="#9078a8" fill-opacity="0.25"/><rect x="10" y="22" width="1" height="1" fill="#48a8a8" fill-opacity="0.50"/><rect x="11" y="22" width="1" height="1" fill="#48a8a8"/><rect x="12" y="22" width="2" height="1" fill="#48a8c0"/><rect x="14" y="22" width="2" height="1" fill="#3090c0"/><rect x="16" y="22" width="3" height="1" fill="#3090d8"/><rect x="19" y="22" width="7" height="1" fill="#3090f0"/><rect x="26" y="22" width="4" height="1" fill="#4890f0"/><rect x="30" y="22" width="1" height="1" fill="#6078f0"/><rect x="31" y="22" width="2" height="1" fill="#6078d8"/><rect x="33" y="22" width="2" height="1" fill="#7878d8"/><rect x="35" y="22" width="1" height="1" fill="#7878c0"/><rect x="36" y="22" width="1" height="1" fill="#9078c0"/><rect x="37" y="22" width="1" height="1" fill="#9078c0" fill-opacity="0.50"/><rect x="10" y="23" width="1" height="1" fill="#48a8a8" fill-opacity="0.75"/><rect x="11" y="23" width="1" height="1" fill="#48a8c0"/><rect x="12" y="23" width="1" height="1" fill="#30a8c0"/><rect x="13" y="23" width="1" height="1" fill="#3090c0"/><rect x="14" y="23" width="4" height="1" fill="#3090d8"/><rect x="18" y="23" width="9" height="1" fill="#3090f0"/><rect x="27" y="23" width="4" height="1" fill="#4890f0"/><rect x="31" y="23" width="1" height="1" fill="#6090f0"/><rect x="32" y="23" width="1" height="1" fill="#6078f0"/><rect x="33" y="23" width="1" height="1" fill="#6078d8"/><rect x="34" y="23" width="3" height="1" fill="#7878d8"/><rect x="37" y="23" width="1" height="1" fill="#9078c0" fill-opacity="0.75"/><rect x="10" y="24" width="1" height="1" fill="#30a8c0"/><rect x="11" y="24" width="1" height="1" fill="#30a8c0"/><rect x="12" y="24" width="1" height="1" fill="#3090c0"/><rect x="13" y="24" width="4" height="1" fill="#3090d8"/><rect x="17" y="24" width="11" height="1" fill="#3090f0"/><rect x="28" y="24" width="4" height="1" fill="#4890f0"/><rect x="32" y="24" width="2" height="1" fill="#6090f0"/><rect x="34" y="24" width="2" height="1" fill="#6078d8"/><rect x="36" y="24" width="1" height="1" fill="#7878d8"/><rect x="37" y="24" width="1" height="1" fill="#7878d8"/><rect x="9" y="25" width="1" height="1" fill="#30a8c0" fill-opacity="0.25"/><rect x="10" y="25" width="1" height="1" fill="#30a8c0"/><rect x="11" y="25" width="1" height="1" fill="#3090c0"/><rect x="12" y="25" width="4" height="1" fill="#3090d8"/><rect x="16" y="25" width="4" height="1" fill="#3090f0"/><rect x="20" y="25" width="1" height="1" fill="#3090ff"/><rect x="21" y="25" width="1" height="1" fill="#3090f0"/><rect x="22" y="25" width="4" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="26" y="25" width="1" height="1" fill="#3090f0"/><rect x="27" y="25" width="1" height="1" fill="#3090ff"/><rect x="28" y="25" width="1" height="1" fill="#3090f0"/><rect x="29" y="25" width="4" height="1" fill="#4890f0"/><rect x="33" y="25" width="3" height="1" fill="#6090f0"/><rect x="36" y="25" width="1" height="1" fill="#6090d8"/><rect x="37" y="25" width="1" height="1" fill="#7890d8"/><rect x="38" y="25" width="1" height="1" fill="#7878d8" fill-opacity="0.25"/><rect x="9" y="26" width="1" height="1" fill="#30a8c0" fill-opacity="0.50"/><rect x="10" y="26" width="1" height="1" fill="#30a8c0"/><rect x="11" y="26" width="4" height="1" fill="#3090d8"/><rect x="15" y="26" width="5" height="1" fill="#3090f0"/><rect x="20" y="26" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="21" y="26" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="26" y="26" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="27" y="26" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="28" y="26" width="1" height="1" fill="#3090f0"/><rect x="29" y="26" width="1" height="1" fill="#4890ff"/><rect x="30" y="26" width="4" height="1" fill="#4890f0"/><rect x="34" y="26" width="4" height="1" fill="#6090f0"/><rect x="38" y="26" width="1" height="1" fill="#7890d8" fill-opacity="0.50"/><rect x="9" y="27" width="1" height="1" fill="#3090c0" fill-opacity="0.75"/><rect x="10" y="27" width="4" height="1" fill="#3090d8"/><rect x="14" y="27" width="4" height="1" fill="#3090f0"/><rect x="18" y="27" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="29" y="27" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="30" y="27" width="1" height="1" fill="#4890ff"/><rect x="31" y="27" width="4" height="1" fill="#4890f0"/><rect x="35" y="27" width="3" height="1" fill="#6090f0"/><rect x="38" y="27" width="1" height="1" fill="#6090f0" fill-opacity="0.75"/><rect x="8" y="28" width="1" height="1" fill="#3090c0" fill-opacity="0.25"/><rect x="9" y="28" width="4" height="1" fill="#3090d8"/><rect x="13" y="28" width="4" height="1" fill="#3090f0"/><rect x="17" y="28" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="30" y="28" width="1" height="1" fill="#4890f0" fill-opacity="0.50"/><rect x="31" y="28" width="1" height="1" fill="#4890ff"/><rect x="32" y="28" width="4" height="1" fill="#4890f0"/><rect x="36" y="28" width="3" height="1" fill="#6090f0"/><rect x="39" y="28" width="1" height="1" fill="#6090f0" fill-opacity="0.25"/><rect x="8" y="29" width="1" height="1" fill="#3090d8" fill-opacity="0.50"/><rect x="9" y="29" width="3" height="1" fill="#3090d8"/><rect x="12" y="29" width="4" height="1" fill="#3090f0"/><rect x="16" y="29" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="31" y="29" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="32" y="29" width="1" height="1" fill="#4890ff"/><rect x="33" y="29" width="4" height="1" fill="#4890f0"/><rect x="37" y="29" width="2" height="1" fill="#6090f0"/><rect x="39" y="29" width="1" height="1" fill="#6090f0" fill-opacity="0.50"/><rect x="8" y="30" width="1" height="1" fill="#3090d8" fill-opacity="0.75"/><rect x="9" y="30" width="2" height="1" fill="#3090d8"/><rect x="11" y="30" width="5" height="1" fill="#3090f0"/><rect x="32" y="30" width="1" height="1" fill="#4890ff"/><rect x="33" y="30" width="6" height="1" fill="#4890f0"/><rect x="39" y="30" width="1" height="1" fill="#6090f0" fill-opacity="0.75"/><rect x="7" y="31" width="1" height="1" fill="#3090d8" fill-opacity="0.25"/><rect x="8" y="31" width="2" height="1" fill="#3090d8"/><rect x="10" y="31" width="4" height="1" fill="#3090f0"/><rect x="14" y="31" width="1" height="1" fill="#3090ff"/><rect x="15" y="31" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="32" y="31" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="33" y="31" width="1" height="1" fill="#4890ff"/><rect x="34" y="31" width="6" height="1" fill="#4890f0"/><rect x="40" y="31" width="1" height="1" fill="#6090f0" fill-opacity="0.25"/><rect x="7" y="32" width="1" height="1" fill="#3090d8" fill-opacity="0.50"/><rect x="8" y="32" width="1" height="1" fill="#3090d8"/><rect x="9" y="32" width="5" height="1" fill="#3090f0"/><rect x="14" y="32" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="33" y="32" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="34" y="32" width="1" height="1" fill="#4890ff"/><rect x="35" y="32" width="5" height="1" fill="#4890f0"/><rect x="40" y="32" width="1" height="1" fill="#4890f0" fill-opacity="0.50"/><rect x="7" y="33" width="1" height="1" fill="#3090d8" fill-opacity="0.75"/><rect x="8" y="33" width="1" height="1" fill="#3090d8"/><rect x="9" y="33" width="5" height="1" fill="#3090f0"/><rect x="14" y="33" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="34" y="33" width="1" height="1" fill="#3090ff"/><rect x="35" y="33" width="1" height="1" fill="#4890ff"/><rect x="36" y="33" width="4" height="1" fill="#4890f0"/><rect x="40" y="33" width="1" height="1" fill="#4890f0"/><rect x="6" y="34" width="1" height="1" fill="#3090d8" fill-opacity="0.50"/><rect x="7" y="34" width="1" height="1" fill="#3090d8"/><rect x="8" y="34" width="4" height="1" fill="#3090f0"/><rect x="12" y="34" width="1" height="1" fill="#3090ff"/><rect x="13" y="34" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="34" y="34" width="1" height="1" fill="#3090ff" fill-opacity="0.50"/><rect x="35" y="34" width="4" height="1" fill="#4890ff"/><rect x="39" y="34" width="1" height="1" fill="#4890f0"/><rect x="40" y="34" width="1" height="1" fill="#4890ff"/><rect x="41" y="34" width="1" height="1" fill="#4890f0" fill-opacity="0.50"/><rect x="6" y="35" width="1" height="1" fill="#3090d8" fill-opacity="0.75"/><rect x="7" y="35" width="6" height="1" fill="#3090f0"/><rect x="35" y="35" width="1" height="1" fill="#3090ff"/><rect x="36" y="35" width="1" height="1" fill="#3090ff"/><rect x="37" y="35" width="4" height="1" fill="#4890ff"/><rect x="41" y="35" width="1" height="1" fill="#4890f0" fill-opacity="0.75"/><rect x="5" y="36" width="1" height="1" fill="#3090d8" fill-opacity="0.25"/><rect x="6" y="36" width="1" height="1" fill="#3090f0"/><rect x="7" y="36" width="1" height="1" fill="#3090f0"/><rect x="8" y="36" width="3" height="1" fill="#3090f0"/><rect x="11" y="36" width="1" height="1" fill="#3090ff"/><rect x="12" y="36" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="35" y="36" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="36" y="36" width="3" height="1" fill="#3090ff"/><rect x="39" y="36" width="3" height="1" fill="#4890ff"/><rect x="42" y="36" width="1" height="1" fill="#4890f0" fill-opacity="0.50"/><rect x="5" y="37" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="6" y="37" width="1" height="1" fill="#3090f0"/><rect x="7" y="37" width="1" height="1" fill="#3090f0"/><rect x="8" y="37" width="3" height="1" fill="#3090f0"/><rect x="11" y="37" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="36" y="37" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="37" y="37" width="3" height="1" fill="#3090ff"/><rect x="40" y="37" width="2" height="1" fill="#4890ff"/><rect x="42" y="37" width="1" height="1" fill="#4890ff" fill-opacity="0.75"/><rect x="4" y="38" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="5" y="38" width="1" height="1" fill="#3090f0"/><rect x="6" y="38" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="7" y="38" width="1" height="1" fill="#3090f0"/><rect x="8" y="38" width="3" height="1" fill="#3090f0"/><rect x="11" y="38" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="37" y="38" width="5" height="1" fill="#3090ff"/><rect x="42" y="38" width="1" height="1" fill="#4890ff"/><rect x="43" y="38" width="1" height="1" fill="#4890f0" fill-opacity="0.50"/><rect x="3" y="39" width="1" height="1" fill="#3090d8" fill-opacity="0.25"/><rect x="4" y="39" width="2" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="6" y="39" width="2" height="1" fill="#3090f0"/><rect x="8" y="39" width="2" height="1" fill="#3090f0"/><rect x="10" y="39" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="37" y="39" width="1" height="1" fill="#3090ff" fill-opacity="0.25"/><rect x="38" y="39" width="4" height="1" fill="#3090ff"/><rect x="42" y="39" width="1" height="1" fill="#3090f0"/><rect x="43" y="39" width="1" height="1" fill="#4890f0"/><rect x="44" y="39" width="1" height="1" fill="#4890f0" fill-opacity="0.25"/><rect x="3" y="40" width="3" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="6" y="40" width="2" height="1" fill="#3090f0"/><rect x="8" y="40" width="1" height="1" fill="#3090f0"/><rect x="9" y="40" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="38" y="40" width="1" height="1" fill="#3090ff" fill-opacity="0.50"/><rect x="39" y="40" width="5" height="1" fill="#3090ff"/><rect x="44" y="40" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="2" y="41" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="3" y="41" width="4" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="7" y="41" width="1" height="1" fill="#3090f0"/><rect x="8" y="41" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="39" y="41" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="40" y="41" width="5" height="1" fill="#3090ff"/><rect x="45" y="41" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="1" y="42" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="2" y="42" width="4" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="6" y="42" width="1" height="1" fill="#3090f0"/><rect x="7" y="42" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="40" y="42" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="41" y="42" width="5" height="1" fill="#3090ff"/><rect x="46" y="42" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="0" y="43" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="1" y="43" width="4" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="5" y="43" width="1" height="1" fill="#3090f0"/><rect x="6" y="43" width="1" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="41" y="43" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="42" y="43" width="3" height="1" fill="#3090ff"/><rect x="45" y="43" width="1" height="1" fill="#3090ff"/><rect x="46" y="43" width="1" height="1" fill="#3090ff"/><rect x="47" y="43" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="0" y="44" width="4" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="4" y="44" width="1" height="1" fill="#3090f0"/><rect x="5" y="44" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="42" y="44" width="1" height="1" fill="#3090ff" fill-opacity="0.50"/><rect x="43" y="44" width="3" height="1" fill="#3090ff"/><rect x="46" y="44" width="1" height="1" fill="#3090ff"/><rect x="47" y="44" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="0" y="45" width="1" height="1" fill="#3090f0" fill-opacity="0.50"/><rect x="1" y="45" width="3" height="1" fill="#3090f0" fill-opacity="0.75"/><rect x="4" y="45" width="1" height="1" fill="#3090f0" fill-opacity="0.25"/><rect x="43" y="45" width="1" height="1" fill="#3090ff" fill-opacity="0.25"/><rect x="44" y="45" width="1" height="1" fill="#3090ff" fill-opacity="0.75"/><rect x="45" y="45" width="1" height="1" fill="#3090ff"/><rect x="46" y="45" width="1" height="1" fill="#3090ff"/><rect x="47" y="45" width="1" height="1" fill="#3090ff" fill-opacity="0.50"/>"##,
};
icon!(CHECK, r#"<path d="M20 6 9 17l-5-5"/>"#);
icon!(CIRCLE, r#"<circle cx="12" cy="12" r="9"/>"#);
icon!(
    GRIP,
    r#"<circle cx="9" cy="5" r="1"/><circle cx="9" cy="12" r="1"/><circle cx="9" cy="19" r="1"/><circle cx="15" cy="5" r="1"/><circle cx="15" cy="12" r="1"/><circle cx="15" cy="19" r="1"/>"#
);
icon!(
    CHART,
    r#"<path d="M5 21v-6"/><path d="M12 21V3"/><path d="M19 21V9"/>"#
);
icon!(
    SLIDERS,
    r#"<path d="M21 4h-7M10 4H3M21 12h-9M8 12H3M21 20h-5M12 20H3M14 2v4M8 10v4M16 18v4"/>"#
);
icon!(
    TRENDING_UP,
    r#"<path d="M16 7h6v6"/><path d="m22 7-8.5 8.5-5-5L2 17"/>"#
);
icon!(
    TRENDING_DOWN,
    r#"<path d="M16 17h6v-6"/><path d="m22 17-8.5-8.5-5 5L2 7"/>"#
);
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
    EXTERNAL_LINK,
    r#"<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>"#
);
icon!(
    RADIO_TOWER,
    r#"<path d="M4.9 16.1C1 12.2 1 5.8 4.9 1.9"/><path d="M7.8 4.7a6.14 6.14 0 0 0-.8 7.5"/><circle cx="12" cy="9" r="2"/><path d="M16.2 4.8c2 2 2.26 5.11.8 7.47"/><path d="M19.1 1.9a9.96 9.96 0 0 1 0 14.1"/><path d="M9.5 18h5"/><path d="m8 22 4-11 4 11"/>"#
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
    IMAGE,
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><circle cx="9" cy="9" r="2"/><path d="m21 15-3.1-3.1a2 2 0 0 0-2.8 0L6 21"/>"#
);
icon!(
    UNDO_2,
    r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>"#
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
    SCALE,
    r#"<path d="M12 3v18"/><path d="m19 8 3 8a5 5 0 0 1-6 0zV7"/><path d="M3 7h1a17 17 0 0 0 8-2 17 17 0 0 0 8 2h1"/><path d="m5 8 3 8a5 5 0 0 1-6 0zV7"/><path d="M7 21h10"/>"#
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
icon!(
    UNDO,
    r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11"/>"#
);
icon!(
    ALARM_OFF,
    r#"<path d="M6.87 6.87a8 8 0 1 0 11.26 11.26"/><path d="M19.9 14.25a8 8 0 0 0-9.15-9.15"/><path d="m22 6-3-3"/><path d="M6.26 18.67 4 21"/><path d="m2 2 20 20"/><path d="M4 4 2 6"/>"#
);
// lucide `git-branch`, `folder-git`, `folder-git-2` and `refresh-cw`, as T3's branch toolbar uses.
icon!(
    GIT_BRANCH,
    r#"<path d="M15 6a9 9 0 0 0-9 9V3"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/>"#
);
icon!(
    FOLDER_GIT,
    r#"<circle cx="12" cy="13" r="2"/><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/><path d="M14 13h3"/><path d="M7 13h3"/>"#
);
icon!(
    FOLDER_GIT_2,
    r#"<path d="M18 19a5 5 0 0 1-5-5v8"/><path d="M9 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v5"/><circle cx="13" cy="12" r="2"/><circle cx="20" cy="19" r="2"/>"#
);
icon!(
    ACTIVITY,
    r#"<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>"#
);
icon!(
    CPU,
    r#"<rect x="4" y="4" width="16" height="16" rx="2"/><rect x="9" y="9" width="6" height="6" rx="1"/><path d="M15 2v2M15 20v2M2 15h2M2 9h2M20 15h2M20 9h2M9 2v2M9 20v2"/>"#
);
icon!(
    HARD_DRIVE,
    r#"<path d="M22 12H2"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/><path d="M6 16h.01M10 16h.01"/>"#
);
icon!(
    DATABASE,
    r#"<ellipse cx="12" cy="5" rx="9" ry="3"/><path d="M3 5v14a9 3 0 0 0 18 0V5"/><path d="M3 12a9 3 0 0 0 18 0"/>"#
);
icon!(
    MEMORY_STICK,
    r#"<path d="M6 19v-3M10 19v-3M14 19v-3M18 19v-3M8 11V9M16 11V9M12 11V9M2 15h20"/><path d="M2 7a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v1.1a2 2 0 0 0 0 3.837V17a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-5.1a2 2 0 0 0 0-3.837Z"/>"#
);
icon!(
    REFRESH,
    r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#
);
icon!(
    HISTORY,
    r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>"#
);
icon!(
    CHECKOUT,
    r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
);

// lucide rows-3, columns-2, text-wrap, pilcrow, chevrons-down-up, chevrons-up-down, arrow-right:
// T3's diff toolbar.
icon!(
    ROWS_3,
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M21 9H3"/><path d="M21 15H3"/>"#
);
icon!(
    COLUMNS_2,
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M12 3v18"/>"#
);
icon!(
    TEXT_WRAP,
    r#"<path d="m16 16-3 3 3 3"/><path d="M3 12h14.5a1 1 0 0 1 0 7H13"/><path d="M3 19h6"/><path d="M3 5h18"/>"#
);
icon!(
    PILCROW,
    r#"<path d="M13 4v16"/><path d="M17 4v16"/><path d="M19 4H9.5a4.5 4.5 0 0 0 0 9H13"/>"#
);
icon!(
    CHEVRONS_DOWN_UP,
    r#"<path d="m7 20 5-5 5 5"/><path d="m7 4 5 5 5-5"/>"#
);
icon!(
    CHEVRONS_UP_DOWN,
    r#"<path d="m7 15 5 5 5-5"/><path d="m7 9 5-5 5 5"/>"#
);
// lucide arrow-right-left: T3's context handoff row.
icon!(
    ARROW_RIGHT_LEFT,
    r#"<path d="m16 3 4 4-4 4"/><path d="M20 7H4"/><path d="m8 21-4-4 4-4"/><path d="M4 17h16"/>"#
);
icon!(
    ARROW_RIGHT_LONG,
    r#"<path d="M5 12h14"/><path d="m12 5 7 7-7 7"/>"#
);

// lucide square-split-horizontal, square-split-vertical, plus, square-terminal, square: T3's
// terminal drawer.
icon!(
    SQUARE_SPLIT_HORIZONTAL,
    r#"<path d="M8 19H5c-1 0-2-1-2-2V7c0-1 1-2 2-2h3"/><path d="M16 5h3c1 0 2 1 2 2v10c0 1-1 2-2 2h-3"/><path d="M12 4v16"/>"#
);
icon!(
    SQUARE_SPLIT_VERTICAL,
    r#"<path d="M5 8V5c0-1 1-2 2-2h10c1 0 2 1 2 2v3"/><path d="M19 16v3c0 1-1 2-2 2H7c-1 0-2-1-2-2v-3"/><path d="M4 12h16"/>"#
);
icon!(PLUS, r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#);
icon!(MINUS, r#"<path d="M5 12h14"/>"#);
icon!(
    TERMINAL_SQUARE,
    r#"<path d="m7 11 2-2-2-2"/><path d="M11 13h4"/><rect width="18" height="18" x="3" y="3" rx="2" ry="2"/>"#
);
icon!(
    SQUARE,
    r#"<rect width="18" height="18" x="3" y="3" rx="2"/>"#
);

// lucide play, flask-conical, list-checks, bug, download: T3's project action icons.
icon!(PLAY_OUTLINE, r#"<path d="M6 3 20 12 6 21Z"/>"#);
icon!(
    FLASK_CONICAL,
    r#"<path d="M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2"/><path d="M6.453 15h11.094"/><path d="M8.5 2h7"/>"#
);
// lucide flask-conical-off.
icon!(
    FLASK_CONICAL_OFF,
    r#"<path d="M10 2v2.343"/><path d="M14 2v6.343"/><path d="m2 2 20 20"/><path d="M20 20a2 2 0 0 1-2 2H6a2 2 0 0 1-1.755-2.96l5.227-9.563"/><path d="M6.453 15H15"/><path d="M8.5 2h7"/>"#
);
icon!(
    LIST_CHECKS,
    r#"<path d="m3 17 2 2 4-4"/><path d="m3 7 2 2 4-4"/><path d="M13 6h8"/><path d="M13 12h8"/><path d="M13 18h8"/>"#
);
icon!(
    BUG,
    r#"<path d="m8 2 1.88 1.88"/><path d="M14.12 3.88 16 2"/><path d="M9 7.13v-1a3.003 3.003 0 1 1 6 0v1"/><path d="M12 20c-3.3 0-6-2.7-6-6v-3a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v3c0 3.3-2.7 6-6 6"/><path d="M12 20v-9"/><path d="M6.53 9C4.6 8.8 3 7.1 3 5"/><path d="M6 13H2"/><path d="M3 21c0-2.1 1.7-3.9 3.8-4"/><path d="M20.97 5c0 2.1-1.6 3.8-3.5 4"/><path d="M22 13h-4"/><path d="M17.2 17c2.1.1 3.8 1.9 3.8 4"/>"#
);
icon!(
    DOWNLOAD,
    r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/><path d="M12 15V3"/>"#
);

// lucide code-xml: the file viewer's "Show markdown source".
icon!(
    CODE,
    r#"<path d="m18 16 4-4-4-4"/><path d="m6 8-4 4 4 4"/><path d="m14.5 4-5 16"/>"#
);

// lucide file-search: T3's "Go to file".
icon!(
    FILE_SEARCH,
    r#"<path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M4.268 21a2 2 0 0 0 1.727 1H18a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v3"/><path d="m9 18-1.5-1.5"/><circle cx="5" cy="14" r="3"/>"#
);

// lucide target: T3's goal row.
icon!(
    TARGET,
    r#"<circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="6"/><circle cx="12" cy="12" r="2"/>"#
);

// lucide folder-tree: T3's "Show file explorer".
icon!(
    FOLDER_TREE,
    r#"<path d="M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z"/><path d="M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.92-.6H13a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z"/><path d="M3 5a2 2 0 0 0 2 2h3"/><path d="M3 3v13a2 2 0 0 0 2 2h3"/>"#
);

// lucide table-2: T3's "Show table".
icon!(
    TABLE,
    r#"<path d="M9 3H5a2 2 0 0 0-2 2v4m6-6h10a2 2 0 0 1 2 2v4M9 3v18m0 0h10a2 2 0 0 0 2-2V9M9 21H5a2 2 0 0 1-2-2V9m0 0h18"/>"#
);

// lucide message-circle: T3's review comment chip and card.
icon!(
    MESSAGE_CIRCLE,
    r#"<path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z"/>"#
);
// lucide quote: T3's "Cite" and assistant quote chip.
icon!(
    QUOTE,
    r#"<path d="M16 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z"/><path d="M5 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z"/>"#
);

// lucide git-commit-horizontal: T3's Commit.
icon!(
    GIT_COMMIT,
    r#"<circle cx="12" cy="12" r="3"/><path d="M3 12h6m6 0h6"/>"#
);
// lucide cloud-upload: T3's Push and Publish.
icon!(
    CLOUD_UPLOAD,
    r#"<path d="M12 13v8"/><path d="M4 14.9A7 7 0 1 1 15.7 8h1.8a4.5 4.5 0 0 1 2.5 8.24"/><path d="m8 17 4-4 4 4"/>"#
);
// lucide cloud-download: T3's Pull.
icon!(
    CLOUD_DOWNLOAD,
    r#"<path d="M12 13v8l-4-4"/><path d="m12 21 4-4"/><path d="M4.39 15.27A7 7 0 1 1 15.7 8h1.8a4.5 4.5 0 0 1 2.44 8.28"/>"#
);
// lucide gitlab.
icon!(
    GITLAB,
    r#"<path d="m22 13.29-3.33-10a.42.42 0 0 0-.14-.18.38.38 0 0 0-.22-.11.39.39 0 0 0-.23.07.42.42 0 0 0-.14.18l-2.26 6.67H8.32L6.1 3.26a.42.42 0 0 0-.1-.18.38.38 0 0 0-.26-.08.39.39 0 0 0-.23.07.42.42 0 0 0-.14.18L2 13.29a.74.74 0 0 0 .27.83L12 21l9.69-6.88a.71.71 0 0 0 .31-.83Z"/>"#
);
// lucide github: GitHub's pull request actions.
icon!(
    GITHUB,
    r#"<path d="M15 22v-4a4.8 4.8 0 0 0-1-3.5c3 0 6-2 6-5.5.08-1.25-.27-2.48-1-3.5.28-1.15.28-2.35 0-3.5 0 0-1 0-3 1.5-2.64-.5-5.36-.5-8 0C6 2 5 2 5 2c-.3 1.15-.3 2.35 0 3.5A5.4 5.4 0 0 0 4 9c0 3.5 3 5.5 6 5.5-.39.49-.68 1.05-.85 1.65-.17.6-.22 1.23-.15 1.85v4"/><path d="M9 18c-4.51 2-5-2-5-4"/>"#
);
// lucide info.
icon!(
    INFO,
    r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4m0-4h.01"/>"#
);
// lucide git-pull-request.
icon!(
    GIT_PR,
    r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M13 6h3a2 2 0 0 1 2 2v7M6 9v12"/>"#
);
// lucide git-pull-request-draft.
icon!(
    GIT_PR_DRAFT,
    r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M18 6V5m0 6v-1M6 9v12"/>"#
);
// lucide git-pull-request-closed.
icon!(
    GIT_PR_CLOSED,
    r#"<circle cx="6" cy="6" r="3"/><path d="M6 9v12m15-18-6 6m6 0-6-6m3 8v3"/><circle cx="18" cy="18" r="3"/>"#
);
// lucide git-merge.
icon!(
    GIT_MERGE,
    r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M6 21V9a9 9 0 0 0 9 9"/>"#
);
// lucide file-diff: T3's Changes row.
icon!(
    FILE_DIFF,
    r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M9 10h6m-3-3v6m-3 4h6"/>"#
);
// lucide git-branch-plus: T3's Initialize Git.
icon!(
    GIT_BRANCH_PLUS,
    r#"<path d="M6 3v12"/><path d="M18 9a3 3 0 1 0 0-6 3 3 0 0 0 0 6z"/><path d="M6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6z"/><path d="M15 6a9 9 0 0 0-9 9m12 0v6m3-3h-6"/>"#
);

icon!(
    ACP_REGISTRY,
    r#"<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>"#
);

icon!(
    FOLDER_SEARCH,
    r#"<circle cx="11.5" cy="12.5" r="2.5"/><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/><path d="M13.3 14.3 15 16"/>"#
);

icon!(
    CAMERA,
    r#"<path d="M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z"/><circle cx="12" cy="13" r="3"/>"#
);
icon!(
    MOUSE_POINTER_CLICK,
    r#"<path d="M14 4.1 12 6"/><path d="m5.1 8-2.9-.8"/><path d="m6 12-1.9 2"/><path d="M7.2 2.2 8 5.1"/><path d="M9.037 9.69a.498.498 0 0 1 .653-.653l11 4.5a.5.5 0 0 1-.074.949l-4.349 1.041a1 1 0 0 0-.74.739l-1.04 4.35a.5.5 0 0 1-.95.074z"/>"#
);
icon!(
    MESSAGES_SQUARE,
    r#"<path d="M14 9a2 2 0 0 1-2 2H6l-4 4V4a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2z"/><path d="M18 9h2a2 2 0 0 1 2 2v11l-4-4h-6a2 2 0 0 1-2-2v-1"/>"#
);

// lucide corner-left-up, git-fork and shield-question-mark: a lineage row's parent and fork
// marks, and the roll-up banner's approval mark.
icon!(
    CORNER_LEFT_UP,
    r#"<path d="M14 9 9 4 4 9"/><path d="M20 20h-7a4 4 0 0 1-4-4V4"/>"#
);
icon!(
    GIT_FORK,
    r#"<circle cx="12" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><circle cx="18" cy="6" r="3"/><path d="M18 9v2c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V9"/><path d="M12 12v3"/>"#
);
icon!(
    SHIELD_QUESTION,
    r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M9.1 9a3 3 0 0 1 5.82 1c0 2-3 3-3 3"/><path d="M12 17h.01"/>"#
);

icon!(
    CIRCLE_DOT,
    r#"<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="1.5" fill="currentColor"/>"#
);
icon!(
    CIRCLE_CHECK,
    r#"<circle cx="12" cy="12" r="9"/><path d="m8.5 12.3 2.4 2.4 4.6-4.9"/>"#
);
icon!(
    CIRCLE_SLASH,
    r#"<circle cx="12" cy="12" r="9"/><path d="m5.6 5.6 12.8 12.8"/>"#
);
icon!(
    CIRCLE_STOP,
    r#"<circle cx="12" cy="12" r="9"/><rect x="9" y="9" width="6" height="6" rx="1"/>"#
);
icon!(
    TICKET,
    r#"<path d="M3 9a2 2 0 0 0 0 6v3h18v-3a2 2 0 0 1 0-6V6H3Z"/><path d="M13 6v12"/>"#
);
// Voice input (Lucide, ISC).
icon!(
    MIC,
    r#"<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><path d="M12 19v3"/>"#
);
icon!(
    PAUSE,
    r#"<rect x="14" y="4" width="4" height="16" rx="1"/><rect x="6" y="4" width="4" height="16" rx="1"/>"#
);
icon!(
    ARROW_DOWN,
    r#"<path d="M12 5v14"/><path d="m19 12-7 7-7-7"/>"#
);
icon!(
    CIRCLE_ALERT,
    r#"<circle cx="12" cy="12" r="10"/><path d="M12 8v4"/><path d="M12 16h.01"/>"#
);
icon!(
    STAR,
    r#"<polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/>"#
);
icon!(
    KEY_ROUND,
    r#"<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z"/><circle cx="16.5" cy="7.5" r=".5"/>"#
);
icon!(
    LANGUAGES,
    r#"<path d="m5 8 6 6"/><path d="m4 14 6-6 2-3"/><path d="M2 5h12"/><path d="M7 2h1"/><path d="m22 22-5-10-5 10"/><path d="M14 18h6"/>"#
);
icon!(
    AUDIO_LINES,
    r#"<path d="M2 10v3"/><path d="M6 6v11"/><path d="M10 3v18"/><path d="M14 8v7"/><path d="M18 5v13"/><path d="M22 10v3"/>"#
);
icon!(
    BATTERY,
    r#"<rect width="16" height="10" x="2" y="7" rx="2" ry="2"/><line x1="22" x2="22" y1="11" y2="13"/>"#
);

icon!(
    REPLY,
    r#"<path d="m9 17-5-5 5-5"/><path d="M20 18v-2a4 4 0 0 0-4-4H4"/>"#
);
icon!(
    REDO_2,
    r#"<path d="m15 14 5-5-5-5"/><path d="M20 9H9.5A5.5 5.5 0 0 0 4 14.5 5.5 5.5 0 0 0 9.5 20H13"/>"#
);
icon!(
    WRAP_TEXT,
    r#"<path d="M3 6h18"/><path d="M3 12h15a3 3 0 1 1 0 6h-4"/><path d="m16 16-2 2 2 2"/><path d="M3 18h7"/>"#
);
icon!(
    STAR_FILLED,
    r#"<polygon fill="currentColor" points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/>"#
);

icon!(
    PLUG,
    r#"<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/>"#
);
// tabler user-exclamation, as T3 has it; lucide circle-dashed.
icon!(
    USER_EXCLAMATION,
    r#"<path d="M8 7a4 4 0 1 0 8 0a4 4 0 0 0-8 0"/><path d="M6 21v-2a4 4 0 0 1 4-4h4c.35 0 .69.04 1 .13"/><path d="M19 16v3"/><path d="M19 22v.01"/>"#
);
icon!(
    CIRCLE_DASHED,
    r#"<path d="M10.1 2.18a10 10 0 0 1 3.8 0"/><path d="M13.9 21.82a10 10 0 0 1-3.8 0"/><path d="M17.61 3.72a10 10 0 0 1 2.69 2.7"/><path d="M2.18 13.9a10 10 0 0 1 0-3.8"/><path d="M20.28 17.61a10 10 0 0 1-2.7 2.69"/><path d="M21.82 10.1a10 10 0 0 1 0 3.8"/><path d="M3.72 6.39a10 10 0 0 1 2.7-2.69"/><path d="M6.39 20.28a10 10 0 0 1-2.69-2.7"/>"#
);
icon!(
    MONITOR,
    r#"<rect width="20" height="14" x="2" y="3" rx="2"/><path d="M8 21h8"/><path d="M12 17v4"/>"#
);

// The programs "Open in" lists: T3's `CursorIcon`, `TraeIcon`, `Zed`, `FileExplorerIcon` and
// `FinderIcon` (`Icons.tsx`). Cursor's is moved to the middle of a square. Those with gradients
// are in `assets/editors`.
brand!(
    CURSOR_EDITOR,
    532.09,
    r#"<path transform="translate(32.68 0)" d="M457.43,125.94L244.42,2.96c-6.84-3.95-15.28-3.95-22.12,0L9.3,125.94c-5.75,3.32-9.3,9.46-9.3,16.11v247.99c0,6.65,3.55,12.79,9.3,16.11l213.01,122.98c6.84,3.95,15.28,3.95,22.12,0l213.01-122.98c5.75-3.32,9.3-9.46,9.3-16.11v-247.99c0-6.65-3.55-12.79-9.3-16.11h-.01ZM444.05,151.99l-205.63,356.16c-1.39,2.4-5.06,1.42-5.06-1.36v-233.21c0-4.66-2.49-8.97-6.53-11.31L24.87,145.67c-2.4-1.39-1.42-5.06,1.36-5.06h411.26c5.84,0,9.49,6.33,6.57,11.39h-.01Z"/>"#
);
brand!(
    TRAE,
    24.0,
    r#"<rect x="1" y="4" width="3" height="14"/><rect x="4" y="18" width="18" height="3"/><rect x="4" y="4" width="18" height="3"/><rect x="19" y="7" width="3" height="11"/><path d="M11 10L13 12L11 14L9 12Z"/><path d="M16 10L18 12L16 14L14 12Z"/>"#
);
brand!(
    ZED,
    96.0,
    r#"<path fill-rule="evenodd" clip-rule="evenodd" d="M9 6a3 3 0 0 0-3 3v66H0V9a9 9 0 0 1 9-9h80.379c4.009 0 6.016 4.847 3.182 7.682L43.055 57.187H57V51h6v7.688a4.5 4.5 0 0 1-4.5 4.5H37.055L26.743 73.5H73.5V36h6v37.5a6 6 0 0 1-6 6H20.743L10.243 90H87a3 3 0 0 0 3-3V21h6v66a9 9 0 0 1-9 9H6.621c-4.009 0-6.016-4.847-3.182-7.682L52.757 39H39v6h-6v-7.5a4.5 4.5 0 0 1 4.5-4.5h21.257l10.5-10.5H22.5V60h-6V22.5a6 6 0 0 1 6-6h52.757L85.757 6H9Z"/>"#
);
pub(crate) static FILE_EXPLORER: Icon = Icon {
    name: "ochre-brand-FILE_EXPLORER",
    view: 24.0,
    body: r##"<path d="M2 5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z" fill="#D99A16"/><path d="M2 9h20v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z" fill="#FFCE45"/><path d="M8 14h8v7H8Z" fill="#58B8E8"/><path d="M10 16h4v2h-4Z" fill="#1879B9"/>"##,
};
pub(crate) static FINDER: Icon = Icon {
    name: "ochre-brand-FINDER",
    view: 24.0,
    body: r##"<rect x="2" y="2" width="20" height="20" rx="4" fill="#36A9F5"/><path d="M13 2h5a4 4 0 0 1 4 4v12a4 4 0 0 1-4 4h-6c-1-4-1-7 0-10H9c0-4 2-8 4-10Z" fill="#D9F1FF"/><path d="M7 7v2m10-2v2M6 15c3 3 9 3 12 0" fill="none" stroke="#163A59" stroke-width="1.5" stroke-linecap="round"/>"##,
};
// lucide app-window: a program whose own icon cannot be read.
icon!(
    APP_WINDOW,
    r#"<rect x="2" y="4" width="20" height="16" rx="2"/><path d="M10 4v4"/><path d="M2 8h20"/><path d="M6 4v4"/>"#
);
