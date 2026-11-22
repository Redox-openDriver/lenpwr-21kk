use alloc::vec::Vec;

use vigor::ChargeMode;

pub const DEVICE: &str = "_SB.PCI0.LPC0.EC0.VPC0";
pub const READ_MODES: &str = "GBMD";
pub const SET_MODE: &str = "SBMC";

const RAPID: u64 = 1 << 2;
const CONSERVATION: u64 = 1 << 5;
const RAPID_SUPPORTED: u64 = 1 << 17;
const CONSERVATION_ON: u64 = 3;
const CONSERVATION_OFF: u64 = 5;
const RAPID_ON: u64 = 7;
const RAPID_OFF: u64 = 8;
const ALLOWED: [u64; 4] = [CONSERVATION_ON, CONSERVATION_OFF, RAPID_ON, RAPID_OFF];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    pub conservation: bool,
    pub rapid: bool,
    pub rapid_supported: bool,
}

pub fn modes(bits: u64) -> Modes {
    Modes { conservation: bits & CONSERVATION != 0, rapid: bits & RAPID != 0, rapid_supported: bits & RAPID_SUPPORTED != 0 }
}

pub fn mode(modes: Modes) -> ChargeMode {
    if modes.conservation {
        ChargeMode::LongLife
    } else if modes.rapid {
        ChargeMode::Fast
    } else {
        ChargeMode::Standard
    }
}

pub fn commands(now: Modes, wanted: ChargeMode) -> Vec<u64> {
    let mut steps = Vec::new();
    match wanted {
        ChargeMode::LongLife => {
            if now.rapid {
                steps.push(RAPID_OFF);
            }
            if !now.conservation {
                steps.push(CONSERVATION_ON);
            }
        }
        ChargeMode::Standard => {
            if now.conservation {
                steps.push(CONSERVATION_OFF);
            }
            if now.rapid {
                steps.push(RAPID_OFF);
            }
        }
        ChargeMode::Fast if now.rapid_supported => {
            if now.conservation {
                steps.push(CONSERVATION_OFF);
            }
            if !now.rapid {
                steps.push(RAPID_ON);
            }
        }
        ChargeMode::Fast => {}
    }
    steps
}

pub fn safe(command: u64) -> bool {
    ALLOWED.contains(&command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_read_from_gbmd_and_reach_any_target_one_mode_at_a_time() {
        let held = modes(CONSERVATION | RAPID_SUPPORTED | 1 << 18 | 1 << 23 | 1 << 28);
        assert_eq!(held, Modes { conservation: true, rapid: false, rapid_supported: true });
        assert_eq!(mode(held), ChargeMode::LongLife);
        assert_eq!(commands(held, ChargeMode::LongLife), [0u64; 0]);
        assert_eq!(commands(held, ChargeMode::Standard), [CONSERVATION_OFF]);
        assert_eq!(commands(held, ChargeMode::Fast), [CONSERVATION_OFF, RAPID_ON]);
        let rapid = modes(RAPID | RAPID_SUPPORTED);
        assert_eq!(mode(rapid), ChargeMode::Fast);
        assert_eq!(commands(rapid, ChargeMode::LongLife), [RAPID_OFF, CONSERVATION_ON]);
        assert_eq!(commands(modes(0), ChargeMode::Fast), [0u64; 0]);
        assert!(commands(rapid, ChargeMode::Standard).iter().chain(&commands(held, ChargeMode::Fast)).all(|command| safe(*command)));
        assert!(!safe(9) && !safe(0x10) && !safe(0));
    }
}
