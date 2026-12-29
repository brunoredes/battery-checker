#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]
//! Ícones na bandeja do Windows com conexão e bateria do mouse Redragon M916-PRO e do fone JBL Quantum 360,
//! e conexão do microfone USB Redragon GM300.
//! Protocolos vêm de engenharia reversa da comunidade (opendragon, omarchy-jbl-quantum, Wireless-Device-Battery-Monitor).

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    NoReceiver,
    NotLinked,
    Battery(u8),
    /// com fio, sem bateria
    Connected,
}

#[derive(Clone, Copy)]
enum Kind {
    Mouse,
    Headset,
    Mic,
}

fn color(s: State) -> [u8; 3] {
    match s {
        State::NoReceiver => [0x80, 0x80, 0x80],
        State::NotLinked => [0x1e, 0x88, 0xe5],
        State::Battery(b) if b <= 15 => [0xe5, 0x39, 0x35],
        State::Battery(b) if b < 50 => [0xfb, 0x8c, 0x00],
        State::Battery(_) | State::Connected => [0x43, 0xa0, 0x47],
    }
}

fn tooltip(kind: Kind, s: State) -> String {
    let name = match kind {
        Kind::Mouse => "Mouse",
        Kind::Headset => "Fone",
        Kind::Mic => "Microfone",
    };
    match (kind, s) {
        (Kind::Mic, State::NoReceiver) => format!("{name}: desconectado"),
        (_, State::NoReceiver) => format!("{name}: receiver desconectado"),
        (_, State::NotLinked) => format!("{name}: desconectado do receiver"),
        (_, State::Battery(b)) => format!("{name}: {b}%"),
        (_, State::Connected) => format!("{name}: conectado"),
    }
}

/// Ícone 32x32 RGBA: silhueta do dispositivo, na cor do estado.
fn icon_rgba(kind: Kind, s: State) -> Vec<u8> {
    let [r, g, b] = color(s);
    let mut px = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32 {
        for x in 0..32 {
            let (fx, fy) = (x as f32 + 0.5 - 16.0, y as f32 + 0.5 - 16.0);
            let on = match kind {
                // corpo elíptico com a fenda entre os botões
                Kind::Mouse => (fx / 10.0).powi(2) + (fy / 15.0).powi(2) <= 1.0 && !(fx.abs() < 1.0 && fy < -3.0),
                // arco superior + duas conchas
                Kind::Headset => {
                    let d = (fx * fx + fy * fy).sqrt();
                    (fy <= 0.0 && (10.0..=13.0).contains(&d)) || ((3..10).contains(&x) || (22..29).contains(&x)) && (14..29).contains(&y)
                }
                // cápsula + haste + base
                Kind::Mic => {
                    let cap = (fx * fx + (fy - fy.clamp(-9.0, -2.0)).powi(2)).sqrt() <= 6.0;
                    cap || (fx.abs() < 1.5 && (4.0..12.0).contains(&fy)) || (fx.abs() < 8.0 && (12.0..15.0).contains(&fy))
                }
            };
            px.extend_from_slice(&[r, g, b, if on { 255 } else { 0 }]);
        }
    }
    px
}

/// Checksum Compx: 0x55 menos a soma dos 16 primeiros bytes.
fn compx_checksum(p: &[u8]) -> u8 {
    0x55u8.wrapping_sub(p[..16].iter().fold(0u8, |a, &b| a.wrapping_add(b)))
}

fn compx_packet(cmd: u8) -> [u8; 17] {
    let mut p = [0u8; 17];
    p[0] = 0x08;
    p[1] = cmd;
    p[16] = compx_checksum(&p);
    p
}

#[cfg(windows)]
mod app {
    use super::*;
    use hidapi::{HidApi, HidDevice};
    use std::{sync::mpsc, thread, time::{Duration, Instant}};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};

    const REDRAGON_VID: u16 = 0x3554;
    // shortcut: PIDs vistos pela comunidade (receivers F5D5/F55D/F55F/F54F, cabo F55E); se o seu não estiver aqui, adicione (Gerenciador de Dispositivos > ID de hardware).
    const REDRAGON_PIDS: [u16; 5] = [0xF5D5, 0xF55D, 0xF55F, 0xF54F, 0xF55E];
    const JBL_VID: u16 = 0x0ECB;
    const JBL_PID: u16 = 0x2115;
    // GM300 usa chip de áudio C-Media; a interface HID de volume dele basta para saber se está plugado
    const GM300: (u16, u16) = (0x0D8C, 0x0135);
    const POLL: Duration = Duration::from_secs(5);

    fn mouse(api: &HidApi) -> State {
        let mut best = State::NoReceiver;
        for info in api.device_list().filter(|d| d.vendor_id() == REDRAGON_VID && REDRAGON_PIDS.contains(&d.product_id())) {
            best = State::NotLinked;
            if info.usage_page() != 0xFF02 {
                continue;
            }
            let Ok(dev) = info.open_device(api) else { continue };
            // 0x03 é respondido pelo próprio receiver: byte 6 = 0 => mouse desligado ou dormindo
            if compx(&dev, 0x03, 1000).is_some_and(|r| r[6] == 0) {
                continue;
            }
            if let Some(r) = compx(&dev, 0x04, 1500).filter(|r| r[6] <= 100) {
                return State::Battery(r[6]);
            }
        }
        best
    }

    fn compx(dev: &HidDevice, cmd: u8, wait_ms: u64) -> Option<[u8; 17]> {
        dev.write(&compx_packet(cmd)).ok()?;
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut r = [0u8; 17];
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut r, left.as_millis() as i32).ok()?;
            if n == 0 {
                return None;
            }
            if n >= 17 && r[0] == 0x08 && r[1] == cmd && r[16] == compx_checksum(&r) {
                return Some(r);
            }
        }
        None
    }

    fn headset(api: &HidApi) -> State {
        let mut best = State::NoReceiver;
        for info in api.device_list().filter(|d| d.vendor_id() == JBL_VID && d.product_id() == JBL_PID) {
            best = State::NotLinked;
            if info.interface_number() != 5 {
                continue;
            }
            let Ok(dev) = info.open_device(api) else { continue };
            if jbl_feature(&dev, 0x68) != Some(1) {
                continue;
            }
            if let Some(b @ 0..=100) = jbl_feature(&dev, 0x49) {
                return State::Battery(b);
            }
        }
        best
    }

    fn jbl_feature(dev: &HidDevice, id: u8) -> Option<u8> {
        let mut buf = [0u8; 64];
        buf[0] = id;
        dev.get_feature_report(&mut buf).ok()?;
        // o firmware responde id desconhecido com o report anterior, então confere o eco
        (buf[0] == id).then_some(buf[1])
    }

    fn mic(api: &HidApi) -> State {
        if api.device_list().any(|d| (d.vendor_id(), d.product_id()) == GM300) { State::Connected } else { State::NoReceiver }
    }

    fn set(tray: &TrayIcon, kind: Kind, s: State) {
        let _ = tray.set_icon(Icon::from_rgba(icon_rgba(kind, s), 32, 32).ok());
        let _ = tray.set_tooltip(Some(tooltip(kind, s)));
    }

    pub fn run() {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let Ok(mut api) = HidApi::new() else { return };
            loop {
                let _ = api.refresh_devices();
                if tx.send([mouse(&api), headset(&api), mic(&api)]).is_err() {
                    return;
                }
                thread::sleep(POLL);
            }
        });

        let quit = MenuItem::new("Sair", true, None);
        let menu = Menu::new();
        menu.append(&quit).expect("menu");
        let build = |kind| {
            let tray = TrayIconBuilder::new().with_menu(Box::new(menu.clone())).build().expect("tray icon");
            set(&tray, kind, State::NoReceiver);
            (kind, tray)
        };
        // criados na ordem inversa: o Windows mostra o mais novo à esquerda
        let mic_tray = build(Kind::Mic);
        let fone = build(Kind::Headset);
        let trays = [build(Kind::Mouse), fone, mic_tray];

        let mut last = [State::NoReceiver; 3];
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if MenuEvent::receiver().try_recv().is_ok_and(|e| e.id == *quit.id()) {
                return;
            }
            if let Ok(now) = rx.try_recv() {
                for (((kind, tray), s), old) in trays.iter().zip(now).zip(last) {
                    if s != old {
                        set(tray, *kind, s);
                    }
                }
                last = now;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn main() {
    #[cfg(windows)]
    app::run();
    #[cfg(not(windows))]
    eprintln!("só roda no Windows");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compx_packets_match_known_captures() {
        assert_eq!(compx_packet(0x04)[16], 0x49);
        assert_eq!(compx_packet(0x03)[16], 0x4A);
        assert_eq!(compx_packet(0x12)[16], 0x3B);
    }

    #[test]
    fn color_thresholds() {
        let all = [State::NoReceiver, State::NotLinked, State::Battery(15), State::Battery(16), State::Battery(49), State::Battery(50)].map(color);
        assert_eq!(all[2], color(State::Battery(0))); // vermelho até 15%
        assert_eq!(all[3], all[4]); // laranja de 16 a 49%
        assert_eq!(all[5], color(State::Battery(100))); // verde a partir de 50%
        assert_eq!(all[5], color(State::Connected)); // mic plugado = verde
        assert_eq!(tooltip(Kind::Mic, State::NoReceiver), "Microfone: desconectado");
        let distinct = [all[0], all[1], all[2], all[3], all[5]];
        assert!((0..5).all(|i| (0..i).all(|j| distinct[i] != distinct[j])));
    }

    #[test]
    fn icons_are_32x32_rgba_and_not_empty() {
        for kind in [Kind::Mouse, Kind::Headset, Kind::Mic] {
            let px = icon_rgba(kind, State::Battery(80));
            assert_eq!(px.len(), 32 * 32 * 4);
            assert!(px.chunks(4).filter(|p| p[3] == 255).count() > 100);
        }
    }
}
