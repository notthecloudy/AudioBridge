//! 64-bit replay window (§3.5). Two independent windows exist per session:
//! audio keyed by media timestamp, control keyed by control counter.

/// Sliding replay window. Callers must verify the AEAD tag before calling
/// [`ReplayWindow::accept`]; a forged packet must not poison the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplayWindow {
    highest: u32,
    seen: u64,
    initialized: bool,
}

impl ReplayWindow {
    pub const fn new() -> Self {
        Self {
            highest: 0,
            seen: 0,
            initialized: false,
        }
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub const fn highest(&self) -> u32 {
        self.highest
    }

    /// Exact §3.5 algorithm. Returns `true` when `value` is fresh.
    pub fn accept(&mut self, value: u32) -> bool {
        if !self.initialized {
            self.highest = value;
            self.seen = 1;
            self.initialized = true;
            return true;
        }
        let diff = value.wrapping_sub(self.highest) as i32;
        if diff > 0 {
            // The `d >= 64` branch is mandatory: Rust and Swift both mask
            // shifts by the operand width, which would wrap to a wrong bitmap.
            self.seen = if diff >= 64 {
                1
            } else {
                (self.seen << diff) | 1
            };
            self.highest = value;
            return true;
        }
        let distance = diff.unsigned_abs();
        if distance >= 64 {
            return false;
        }
        let bit = 1u64 << distance;
        if self.seen & bit != 0 {
            return false;
        }
        self.seen |= bit;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::ReplayWindow;

    #[test]
    fn first_value_initializes_the_window() {
        let mut window = ReplayWindow::new();
        assert!(window.accept(7));
        assert!(window.is_initialized());
        assert_eq!(window.highest(), 7);
    }

    #[test]
    fn conformance_table() {
        let mut window = ReplayWindow::new();
        assert!(window.accept(100));
        assert!(window.accept(101));
        assert!(window.accept(103));
        assert!(window.accept(102));
        assert!(!window.accept(102));
        assert!(window.accept(50));
        assert_eq!(window.highest(), 103);
        // 103 − 50 = 53, so the §3.5 algorithm sets bit 53:
        // 0x002000000000000F, matching §7.5.
        assert_eq!(window.seen, 0x0020_0000_0000_000f);
    }

    #[test]
    fn a_jump_of_64_or_more_resets_the_bitmap() {
        let mut window = ReplayWindow::new();
        assert!(window.accept(10));
        assert!(window.accept(74));
        assert_eq!(window.seen, 1);
        // 73 is 1 behind the new highest and must be fresh.
        assert!(window.accept(73));
        // 10 fell out of the window.
        assert!(!window.accept(10));
    }

    #[test]
    fn values_older_than_64_are_rejected() {
        let mut window = ReplayWindow::new();
        assert!(window.accept(100));
        assert!(!window.accept(36));
        assert!(!window.accept(0));
    }

    #[test]
    fn wrapping_serial_arithmetic_is_handled() {
        let mut window = ReplayWindow::new();
        assert!(window.accept(u32::MAX - 1));
        assert!(window.accept(u32::MAX));
        assert!(window.accept(0));
        assert!(window.accept(1));
        assert!(!window.accept(0));
        assert_eq!(window.highest(), 1);
    }
}
