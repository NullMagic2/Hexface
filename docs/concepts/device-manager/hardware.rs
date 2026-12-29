//! Example inventory for the visual prototype.
pub const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><path fill="#76205f" d="M2 8L16 1L30 8V24L16 31L2 24Z"/><path fill="#ff805f" d="M2 8L16 1L30 8L16 18L2 24Z"/><path fill="#d52a64" d="M16 1L30 8V24L16 18L2 24Z"/><path fill="white" d="M6 20L16 12L26 20V24L16 17L6 24Z"/></svg>"##;
pub const STATUS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="#20a579"/></svg>"##;
type Fields = [(&'static str, &'static str); 4];
pub struct Device {
    pub category: &'static str,
    pub name: &'static str,
    pub status: &'static str,
    pub icon: &'static str,
    overview: Fields,
    driver: &'static str,
    location: &'static str,
    vendor: &'static str,
    kind: &'static str,
}
impl Device {
    pub fn caption(&self) -> String {
        if DEVICES
            .iter()
            .filter(|d| d.category == self.category && d.name == self.name)
            .count()
            > 1
        {
            let port = self
                .overview
                .iter()
                .find(|(key, _)| *key == "Connection")
                .map(|(_, v)| *v)
                .filter(|port| {
                    DEVICES
                        .iter()
                        .filter(|d| {
                            d.category == self.category
                                && d.name == self.name
                                && d.overview.contains(&("Connection", *port))
                        })
                        .count()
                        == 1
                })
                .unwrap_or_else(|| self.location.rsplit('/').next().unwrap_or(self.location));
            format!("{} · {}", self.name, port)
        } else {
            self.name.to_owned()
        }
    }
    pub fn matches(&self, q: &str) -> bool {
        [
            self.category,
            self.name,
            self.vendor,
            self.driver,
            self.kind,
            self.location,
            &self.caption(),
        ]
        .iter()
        .any(|s| s.to_lowercase().contains(q))
    }
    pub fn info(&self, page: usize) -> Fields {
        match page {
            0 => self.overview,
            1 => [
                ("Driver", self.driver),
                ("Source", "Linux kernel"),
                ("Version", "6.17.0"),
                ("State", "Loaded"),
            ],
            _ => [
                ("Manufacturer", self.vendor),
                ("Device type", self.kind),
                ("System path", self.location),
                ("Power state", "Active"),
            ],
        }
    }
}
pub const DEVICES: [Device; 10] = [
    Device {
        category: "Displays",
        name: "ASUS PA279",
        status: "Connected",
        icon: DISPLAY,
        overview: [
            ("Resolution", "3840 × 2160"),
            ("Refresh rate", "60 Hz"),
            ("Connection", "HDMI-2"),
            ("Color depth", "10 bits per channel"),
        ],
        driver: "amdgpu",
        vendor: "ASUS",
        kind: "External monitor",
        location: "/sys/class/drm/card1-HDMI-A-2",
    },
    Device {
        category: "Displays",
        name: "ASUS PA279",
        status: "Connected",
        icon: DISPLAY,
        overview: [
            ("Resolution", "2560 × 1440"),
            ("Refresh rate", "60 Hz"),
            ("Connection", "DP-1"),
            ("Color depth", "8 bits per channel"),
        ],
        driver: "amdgpu",
        vendor: "ASUS",
        kind: "External monitor",
        location: "/sys/class/drm/card1-DP-1",
    },
    Device {
        category: "Graphics",
        name: "Radeon RX 7600",
        status: "Active",
        icon: GRAPHICS,
        overview: [
            ("Graphics memory", "8 GB GDDR6"),
            ("Bus", "PCI Express 4.0"),
            ("Compute units", "32"),
            ("Display outputs", "4"),
        ],
        driver: "amdgpu",
        vendor: "AMD",
        kind: "Graphics adapter",
        location: "/sys/class/drm/card1",
    },
    Device {
        category: "Sound",
        name: "Realtek ALC897",
        status: "Ready",
        icon: SOUND,
        overview: [
            ("Output", "Speakers"),
            ("Input", "Microphone"),
            ("Sample rate", "48 kHz"),
            ("Format", "24-bit stereo"),
        ],
        driver: "snd_hda_intel",
        vendor: "Realtek",
        kind: "Audio codec",
        location: "/sys/class/sound/card0",
    },
    Device {
        category: "Wi-Fi",
        name: "Intel Wi-Fi 6 AX200",
        status: "Connected",
        icon: WIFI,
        overview: [
            ("Network", "Studio"),
            ("Frequency", "5 GHz"),
            ("Signal strength", "Excellent"),
            ("Link speed", "1.2 Gbit/s"),
        ],
        driver: "iwlwifi",
        vendor: "Intel",
        kind: "Wireless adapter",
        location: "/sys/class/net/wlp3s0",
    },
    Device {
        category: "Bluetooth",
        name: "Intel Wireless Bluetooth",
        status: "Ready",
        icon: BT,
        overview: [
            ("Bluetooth version", "5.2"),
            ("Connection", "USB"),
            ("Paired devices", "2"),
            ("Discoverable", "No"),
        ],
        driver: "btusb",
        vendor: "Intel",
        kind: "Bluetooth controller",
        location: "/sys/class/bluetooth/hci0",
    },
    Device {
        category: "Storage",
        name: "Samsung 980 PRO",
        status: "Healthy",
        icon: SSD,
        overview: [
            ("Capacity", "1 TB"),
            ("Interface", "NVMe"),
            ("Bus", "PCI Express 4.0"),
            ("Temperature", "36 °C"),
        ],
        driver: "nvme",
        vendor: "Samsung",
        kind: "Solid-state drive",
        location: "/sys/class/block/nvme0n1",
    },
    Device {
        category: "Storage",
        name: "Crucial MX500",
        status: "Healthy",
        icon: SSD,
        overview: [
            ("Capacity", "500 GB"),
            ("Interface", "SATA"),
            ("Bus", "SATA III"),
            ("Temperature", "31 °C"),
        ],
        driver: "ahci",
        vendor: "Crucial",
        kind: "Solid-state drive",
        location: "/sys/class/block/sda",
    },
    Device {
        category: "Input devices",
        name: "Logitech MX Keys",
        status: "Connected",
        icon: KEYS,
        overview: [
            ("Connection", "Bluetooth"),
            ("Battery", "87%"),
            ("Layout", "Portuguese (Brazil)"),
            ("Backlight", "Automatic"),
        ],
        driver: "hid_logitech_hidpp",
        vendor: "Logitech",
        kind: "Keyboard",
        location: "/sys/class/input/input8",
    },
    Device {
        category: "Input devices",
        name: "Logitech MX Master 3",
        status: "Connected",
        icon: MOUSE,
        overview: [
            ("Connection", "Bluetooth"),
            ("Battery", "72%"),
            ("Sensor", "Optical"),
            ("Primary button", "Left"),
        ],
        driver: "hid_logitech_hidpp",
        vendor: "Logitech",
        kind: "Pointer",
        location: "/sys/class/input/input9",
    },
];
const DISPLAY: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
<defs><linearGradient id="sky" x1="0%" y1="0%" x2="0%" y2="100%"><stop stop-color="#ec6ca0"/><stop offset="53%" stop-color="#ffb076"/><stop offset="100%" stop-color="#a178dd"/></linearGradient></defs>
<path fill="#8084a1" d="M27 44H37L39 54H47V57H17V54H25Z"/>
<rect x="1" y="8" width="62" height="40" rx="4" fill="#393754"/>
<rect x="4" y="11" width="56" height="34" rx="1" fill="url(#sky)"/>
<circle cx="41" cy="25" r="7.5" fill="#ffe89a"/>
<path fill="#c76194" d="M4 21L13 18L34 26L42 28L60 21V35H4Z"/>
<path fill="#8952ac" d="M4 22Q23 26 34 32H4ZM60 24L43 31H60Z"/>
<path fill="#613b99" d="M4 27L25 32L41 39L60 34V45H4Z"/>
<path fill="#37296e" d="M4 31L17 34L39 43L60 39V45H4Z"/>
<path stroke="#ffcb89" stroke-width="1.5" d="M33 32H49M37 35H45"/>
</svg>"##;
const GRAPHICS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
<path fill="#c78535" d="M13 44H52V52H13Z"/><path fill="#6650ac" d="M6 13H57Q61 13 61 17V43Q61 47 57 47H6Z"/><path stroke="#484667" stroke-width="4" d="M1 10H7V54"/>
<circle cx="26" cy="30" r="14" fill="#362e69"/><path stroke="#c9c2ff" stroke-width="5" d="M26 19V41M15 30H37M18 22L34 38M18 38L34 22"/><circle cx="26" cy="30" r="5" fill="#8f8dde"/><path stroke="#d5c7ff" stroke-width="3" d="M45 23H56M45 30H56M45 37H56"/>
</svg>"##;
const SOUND: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path fill="#cc446a" d="M4 23H15L31 9Q35 6 35 11V53Q35 58 31 55L15 41H4Z"/><path fill="#ff9180" d="M4 23H15V41H4Z"/><path fill="none" stroke="#a33563" stroke-width="5" stroke-linecap="round" d="M43 22Q53 32 43 42M51 14Q68 32 51 50"/></svg>"##;
const WIFI: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path fill="none" stroke-linecap="round" stroke-width="7" stroke="#2186db" d="M5 23Q32 -1 59 23"/><path fill="none" stroke-linecap="round" stroke-width="7" stroke="#2668c3" d="M14 33Q32 16 50 33"/><path fill="none" stroke-linecap="round" stroke-width="7" stroke="#394cac" d="M23 42Q32 33 41 42"/><circle cx="32" cy="52" r="5" fill="#394cac"/></svg>"##;
const BT: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="10" y="2" width="44" height="60" rx="21" fill="#3562ce"/><path d="M21 20L43 43L31 54V10L43 21L21 44" fill="none" stroke="#ffffff" stroke-width="4.2" stroke-linejoin="round" stroke-linecap="round"/></svg>"##;
const SSD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="4" y="22" width="56" height="34" rx="7" fill="#333955"/><path fill="#8897b6" d="M11 11Q12 7 17 7H47Q52 7 53 11L60 39H4Z"/><rect x="5" y="38" width="54" height="16" rx="6" fill="#464d70"/><path stroke="#dce6ff" stroke-width="3" d="M13 46H35M17 16H41"/><circle cx="50" cy="46" r="3" fill="#58ebcd"/></svg>"##;
const KEYS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="1" y="12" width="62" height="42" rx="7" fill="#474b73"/><rect x="2" y="10" width="60" height="40" rx="6" fill="#737ea7"/><path fill="none" stroke="#fff" stroke-width="5" d="M8 20H13M19 20H24M30 20H35M41 20H46M52 20H57M8 30H13M19 30H24M30 30H35M41 30H46M52 30H57M17 40H47"/></svg>"##;
const MOUSE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="12" y="2" width="40" height="60" rx="20" fill="#48547b"/><rect x="15" y="4" width="34" height="53" rx="17" fill="#b4c1de"/><path d="M32 4V26" fill="none" stroke="#48547b" stroke-width="3"/><rect x="28" y="12" width="8" height="14" rx="4" fill="#414976"/></svg>"##;
