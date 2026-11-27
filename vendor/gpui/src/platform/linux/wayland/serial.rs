use collections::HashMap;

#[derive(Debug, Hash, PartialEq, Eq)]
pub(crate) enum SerialKind {
    InputMethod,
    MouseEnter,
    MousePress,
    KeyPress,
}

#[derive(Debug)]
struct SerialData {
    serial: u32,
}

impl SerialData {
    fn new(value: u32) -> Self {
        Self { serial: value }
    }
}

#[derive(Debug)]
/// Helper for tracking of different serial kinds.
pub(crate) struct SerialTracker {
    serials: HashMap<SerialKind, SerialData>,
    selection_serial: u32,
}

impl SerialTracker {
    pub fn new() -> Self {
        Self {
            serials: HashMap::default(),
            selection_serial: 0,
        }
    }

    pub fn update(&mut self, kind: SerialKind, value: u32) {
        if matches!(kind, SerialKind::MousePress | SerialKind::KeyPress) {
            self.selection_serial = value;
        }
        self.serials.insert(kind, SerialData::new(value));
    }

    /// Wayland selection ownership belongs to the latest pointer or keyboard interaction.
    pub fn selection_serial(&self) -> u32 {
        self.selection_serial
    }

    /// Returns the latest tracked serial of the provided [`SerialKind`]
    ///
    /// Will return 0 if not tracked.
    pub fn get(&self, kind: SerialKind) -> u32 {
        self.serials
            .get(&kind)
            .map(|serial_data| serial_data.serial)
            .unwrap_or(0)
    }
}
