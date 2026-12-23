//! Files dropped on the window under Wayland.
//!
//! winit 0.30 implements drag and drop only on X11, so under Wayland nothing
//! dropped on the window ever arrives: not from a file manager, not from a
//! browser's downloads. This binds its own `wl_data_device` on winit's
//! connection (the way smithay-clipboard shares it) and reads `text/uri-list`.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::AsFd;
use std::sync::mpsc::Sender;

use eframe::egui;

use wayland_backend::client::{Backend, ObjectId};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};

const URI_LIST: &str = "text/uri-list";

/// Starts listening on the Wayland display winit opened. Each drop sends the
/// dropped paths (or URLs) and wakes the UI.
///
/// # Safety
/// `display` must be the live `wl_display` of this process's window, valid
/// for as long as the program runs.
pub unsafe fn start(display: *mut std::ffi::c_void, tx: Sender<Vec<String>>, ctx: egui::Context) {
    // SAFETY: the caller guarantees a live wl_display; the backend only
    // borrows it and never closes it.
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let conn = Connection::from_backend(backend);
    let spawned = std::thread::Builder::new()
        .name("wayland-drop".into())
        .spawn(move || listen(conn, tx, ctx));
    if let Err(e) = spawned {
        log::warn!("no drag and drop: {e}");
    }
}

fn listen(conn: Connection, tx: Sender<Vec<String>>, ctx: egui::Context) {
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = State {
        conn: conn.clone(),
        tx,
        ctx,
        manager: None,
        seats: Vec::new(),
        devices: 0,
        mimes: HashMap::new(),
        offer: None,
        agreed: false,
    };
    if let Err(e) = queue.roundtrip(&mut state) {
        log::warn!("no drag and drop: {e}");
        return;
    }
    let Some(manager) = state.manager.clone() else {
        log::warn!("no drag and drop: the compositor has no wl_data_device_manager");
        return;
    };
    for seat in std::mem::take(&mut state.seats) {
        manager.get_data_device(&seat, &qh, ());
        state.devices += 1;
    }
    log::debug!("drag and drop listening on {} seat(s)", state.devices);
    loop {
        if let Err(e) = queue.blocking_dispatch(&mut state) {
            log::warn!("drag and drop stopped: {e}");
            return;
        }
    }
}

struct State {
    conn: Connection,
    tx: Sender<Vec<String>>,
    ctx: egui::Context,
    manager: Option<WlDataDeviceManager>,
    seats: Vec<WlSeat>,
    devices: usize,
    /// The MIME types each live offer announced.
    mimes: HashMap<ObjectId, Vec<String>>,
    /// The offer over the window right now, if it carries a uri-list.
    offer: Option<WlDataOffer>,
    /// The compositor settled on an action for `offer`. Finishing an offer
    /// without one is a protocol error, which would end winit's connection.
    agreed: bool,
}

impl State {
    fn forget(&mut self, offer: &WlDataOffer) {
        self.mimes.remove(&offer.id());
        offer.destroy();
    }

    /// Reads the dropped list on its own thread: the source writes into the
    /// pipe only after this queue flushes, so reading here would deadlock.
    fn receive(&mut self, offer: WlDataOffer) {
        self.mimes.remove(&offer.id());
        let (mut reader, writer) = match std::io::pipe() {
            Ok(p) => p,
            Err(e) => {
                log::warn!("drop lost: {e}");
                offer.destroy();
                return;
            }
        };
        offer.receive(URI_LIST.into(), writer.as_fd());
        drop(writer);
        let _ = self.conn.flush();
        let agreed = std::mem::take(&mut self.agreed);
        let (tx, ctx, conn) = (self.tx.clone(), self.ctx.clone(), self.conn.clone());
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = reader.read_to_string(&mut text);
            if agreed && offer.version() >= 3 {
                offer.finish();
            }
            offer.destroy();
            let _ = conn.flush();
            let items = parse_uri_list(&text);
            if !items.is_empty() && tx.send(items).is_ok() {
                ctx.request_repaint();
            }
        });
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if interface == WlSeat::interface().name {
            state
                .seats
                .push(registry.bind(name, version.min(5), qh, ()));
        } else if interface == WlDataDeviceManager::interface().name {
            state.manager = Some(registry.bind(name, version.min(3), qh, ()));
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: <WlDataDeviceManager as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.mimes.insert(id.id(), Vec::new());
            }
            wl_data_device::Event::Enter {
                serial,
                id: Some(offer),
                ..
            } => {
                let takes = state
                    .mimes
                    .get(&offer.id())
                    .is_some_and(|m| m.iter().any(|t| t == URI_LIST));
                if takes {
                    state.agreed = false;
                    offer.accept(serial, Some(URI_LIST.into()));
                    if offer.version() >= 3 {
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                    }
                    state.offer = Some(offer);
                } else {
                    offer.accept(serial, None);
                    state.forget(&offer);
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(offer) = state.offer.take() {
                    state.forget(&offer);
                }
            }
            wl_data_device::Event::Drop => {
                if let Some(offer) = state.offer.take() {
                    state.receive(offer);
                }
            }
            // Clipboard offers belong to the clipboard; this device only
            // drops its copy of them.
            wl_data_device::Event::Selection { id: Some(offer) } => state.forget(&offer),
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                if let Some(m) = state.mimes.get_mut(&offer.id()) {
                    m.push(mime_type);
                }
            }
            wl_data_offer::Event::Action { dnd_action } => {
                state.agreed = dnd_action.into_result().is_ok_and(|a| a != DndAction::None);
            }
            _ => {}
        }
    }
}

/// The entries of a `text/uri-list`: local paths for `file://` URIs, other
/// URIs (a link dragged from a page) as they are.
pub fn parse_uri_list(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|uri| match uri.strip_prefix("file://") {
            Some(rest) => {
                let path = rest.strip_prefix("localhost").unwrap_or(rest);
                path.starts_with('/').then(|| percent_decode(path))
            }
            None => Some(uri.to_string()),
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::parse_uri_list;

    #[test]
    fn uri_list_gives_paths_and_links() {
        let text = "# from the browser\r\n\
                    file:///home/me/Descargas/informe%20final.pdf\r\n\
                    file://localhost/tmp/a%C3%B1o.txt\r\n\
                    file://otherhost/x\r\n\
                    https://example.com/page\r\n";
        assert_eq!(
            parse_uri_list(text),
            [
                "/home/me/Descargas/informe final.pdf",
                "/tmp/año.txt",
                "https://example.com/page",
            ]
        );
    }
}
