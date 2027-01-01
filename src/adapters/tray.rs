//! System tray icon using StatusNotifierItem (Linux/Wayland).

use std::sync::LazyLock;

use ksni::{
    Icon, MenuItem, ToolTip, Tray, blocking::Handle, blocking::TrayMethods, menu::StandardItem,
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

/// Keeps the tray service alive and updates the displayed job percentage.
pub struct TrayHandle {
    handle: Handle<SpSearchTray>,
}

impl TrayHandle {
    /// Updates the status percentage shown in the tray menu (`None` when idle).
    pub fn set_progress(&self, progress: Option<u8>) {
        self.handle.update(|tray| {
            tray.progress = progress;
        });
    }

    /// Removes the tray icon from the desktop panel.
    pub fn shutdown(&self) {
        let _ = self.handle.shutdown();
    }
}

/// Spawns the StatusNotifierItem tray service on a background thread.
///
/// Uses `assume_sni_available(true)` so startup succeeds even when no
/// `StatusNotifierWatcher` is present yet (or on desktops without one).
pub fn spawn(on_event: impl Fn(TrayEvent) + Send + Sync + 'static) -> Option<TrayHandle> {
    let tray = SpSearchTray {
        progress: None,
        on_event: Box::new(on_event),
    };
    match tray.assume_sni_available(true).spawn() {
        Ok(handle) => Some(TrayHandle { handle }),
        Err(error) => {
            eprintln!("Couldn't start tray icon: {error}");
            None
        }
    }
}

struct SpSearchTray {
    progress: Option<u8>,
    on_event: Box<dyn Fn(TrayEvent) + Send + Sync>,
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

    fn tool_tip(&self) -> ToolTip {
        let title = match self.progress {
            Some(percent) => format!("{APP_NAME} — {percent}%"),
            None => APP_NAME.into(),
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
        let status_label = match self.progress {
            Some(percent) => format!("{percent}%"),
            None => "Idle".into(),
        };
        let is_processing = self.progress.is_some();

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
                label: status_label,
                enabled: false,
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Stop processing".into(),
                enabled: is_processing,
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
            let r = (sum[0] / count) as u8;
            let g = (sum[1] / count) as u8;
            let b = (sum[2] / count) as u8;
            let a = (sum[3] / count) as u8;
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
    }
}
