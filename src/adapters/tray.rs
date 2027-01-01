//! System tray icon using StatusNotifierItem (Linux/Wayland).

use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, Ordering},
};

use ksni::{
    Error, Icon, MenuItem, ToolTip, Tray, blocking::Handle, blocking::TrayMethods,
    menu::StandardItem,
};

const TRAY_ID: &str = "spsearch";
const APP_NAME: &str = "SPSearch";
/// The installed black and white icon. Desktops recolor icons whose name ends
/// in `-symbolic`, so it's visible on both light and dark panels.
const ICON_NAME: &str = "spsearch-symbolic";
/// The app's icon in color, for when the one above isn't installed. Desktops
/// don't recolor pixmaps, so a black one would be invisible on dark panels.
const ICON_PNG: &[u8] = include_bytes!("../../assets/app/spsearch.png");
const TRAY_ICON_SIZE: usize = 48;
const BYTES_PER_PIXEL: usize = 4;

/// Actions the user can trigger from the tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    InterruptProcessing,
    Quit,
}

/// What the tray tells about processing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStatus {
    Idle,
    /// How much is done, in percent.
    Processing(u8),
    /// Processing stopped with an error that the window shows.
    Failed,
}

/// Keeps the tray service alive and updates what it shows.
pub struct TrayHandle {
    handle: Handle<SpSearchTray>,
    visible: Arc<AtomicBool>,
}

impl TrayHandle {
    pub fn set_status(&self, status: TrayStatus) {
        self.handle.update(|tray| {
            tray.status = status;
        });
    }

    /// Whether a panel shows the icon. Desktops without one, such as GNOME
    /// without an extension, accept it but never show it.
    pub fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Relaxed)
    }

    /// Removes the tray icon from the desktop panel.
    pub fn shutdown(&self) {
        let _ = self.handle.shutdown();
    }
}

/// Spawns the StatusNotifierItem tray service on a background thread.
///
/// Uses `assume_sni_available(true)` so startup succeeds even when no
/// `StatusNotifierWatcher` is present yet, as when the app starts with the
/// session. [`TrayHandle::is_visible`] tells whether the icon is shown.
pub fn spawn(on_event: impl Fn(TrayEvent) + Send + Sync + 'static) -> Option<TrayHandle> {
    let visible = Arc::new(AtomicBool::new(true));
    let tray = SpSearchTray {
        status: TrayStatus::Idle,
        on_event: Box::new(on_event),
        visible: Arc::clone(&visible),
    };
    match tray.assume_sni_available(true).spawn() {
        Ok(handle) => Some(TrayHandle { handle, visible }),
        Err(error) => {
            eprintln!("Couldn't start tray icon: {error}");
            None
        }
    }
}

struct SpSearchTray {
    status: TrayStatus,
    on_event: Box<dyn Fn(TrayEvent) + Send + Sync>,
    visible: Arc<AtomicBool>,
}

impl SpSearchTray {
    fn status_label(&self) -> String {
        match self.status {
            TrayStatus::Idle => "Idle".into(),
            TrayStatus::Processing(percent) => format!("Processing: {percent}%"),
            TrayStatus::Failed => "Processing stopped with an error".into(),
        }
    }
}

impl Tray for SpSearchTray {
    fn id(&self) -> String {
        TRAY_ID.into()
    }

    fn title(&self) -> String {
        APP_NAME.into()
    }

    fn icon_name(&self) -> String {
        ICON_NAME.into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        static PIXMAP: LazyLock<Option<Icon>> = LazyLock::new(decode_tray_icon);
        PIXMAP.iter().cloned().collect()
    }

    fn tray_unavailable(&self, reason: Error) -> bool {
        eprintln!("The tray icon can't be shown: {reason}");
        self.visible.store(false, Ordering::Relaxed);
        // Keeps waiting, in case a panel starts later.
        true
    }

    fn tray_available(&self) {
        self.visible.store(true, Ordering::Relaxed);
    }

    fn tool_tip(&self) -> ToolTip {
        let title = match self.status {
            TrayStatus::Idle => APP_NAME.into(),
            _ => format!("{APP_NAME} — {}", self.status_label()),
        };
        ToolTip {
            title,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        (self.on_event)(TrayEvent::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let is_processing = matches!(self.status, TrayStatus::Processing(_));
        let failed = self.status == TrayStatus::Failed;

        vec![
            StandardItem {
                label: "Open SPSearch".into(),
                activate: Box::new(|this: &mut Self, _| {
                    (this.on_event)(TrayEvent::Show);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.status_label(),
                // Opens the window, which shows the error.
                enabled: failed,
                activate: Box::new(|this: &mut Self, _| {
                    (this.on_event)(TrayEvent::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Stop processing".into(),
                visible: is_processing,
                activate: Box::new(|this: &mut Self, _| {
                    (this.on_event)(TrayEvent::InterruptProcessing);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|this: &mut Self, _| {
                    (this.on_event)(TrayEvent::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Decodes the embedded PNG icon into a compact ARGB32 pixmap for D-Bus SNI.
fn decode_tray_icon() -> Option<Icon> {
    let decoder = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let src_w = info.width as usize;
    let src_h = info.height as usize;
    let src = &buf[..info.buffer_size()];
    let mut data = Vec::with_capacity(TRAY_ICON_SIZE * TRAY_ICON_SIZE * BYTES_PER_PIXEL);

    for y in 0..TRAY_ICON_SIZE {
        let y0 = y * src_h / TRAY_ICON_SIZE;
        let y1 = ((y + 1) * src_h / TRAY_ICON_SIZE).max(y0 + 1).min(src_h);
        for x in 0..TRAY_ICON_SIZE {
            let x0 = x * src_w / TRAY_ICON_SIZE;
            let x1 = ((x + 1) * src_w / TRAY_ICON_SIZE).max(x0 + 1).min(src_w);
            let mut sum = [0u32; BYTES_PER_PIXEL];
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let offset = (sy * src_w + sx) * BYTES_PER_PIXEL;
                    for channel in 0..BYTES_PER_PIXEL {
                        sum[channel] += u32::from(src[offset + channel]);
                    }
                    count += 1;
                }
            }
            let [r, g, b, a] = sum.map(|total| (total / count) as u8);
            // SNI icon_pixmap expects ARGB32 in network byte order.
            data.extend_from_slice(&[a, r, g, b]);
        }
    }

    Some(Icon {
        width: TRAY_ICON_SIZE as i32,
        height: TRAY_ICON_SIZE as i32,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_decodes_to_argb_pixmap() {
        let icon = decode_tray_icon().expect("embedded icon should decode");
        assert_eq!(icon.width, TRAY_ICON_SIZE as i32);
        assert_eq!(icon.height, TRAY_ICON_SIZE as i32);
        assert_eq!(
            icon.data.len(),
            TRAY_ICON_SIZE * TRAY_ICON_SIZE * BYTES_PER_PIXEL
        );
        // A pixel of the front bell, which is #365c6e, in ARGB order.
        let (x, y) = (11, 24);
        let offset = (y * TRAY_ICON_SIZE + x) * BYTES_PER_PIXEL;
        assert_eq!(
            icon.data[offset..offset + BYTES_PER_PIXEL],
            [255, 54, 92, 110]
        );
        // A corner, which is transparent.
        assert_eq!(icon.data[0], 0);
    }
}
