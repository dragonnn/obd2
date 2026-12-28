//! Configure the Lyra controllers over rtnetlink before opening CAN sockets.

use socketcan::nl::{CanBitTiming, CanCtrlModes};
use socketcan::{CanCtrlMode, CanInterface, InterfaceCanParams};

const BITRATE: u32 = 500_000;
const RESTART_MS: u32 = 100;

fn configured(params: &InterfaceCanParams) -> bool {
    params.bit_timing.is_some_and(|bt| bt.bitrate == BITRATE)
        && params.restart_ms == Some(RESTART_MS)
        && params
            .ctrl_mode
            .is_some_and(|mode| !mode.has_mode(CanCtrlMode::Fd))
}

pub(super) fn ensure_up(name: &str) -> socketcan::Result<()> {
    let interface = CanInterface::open(name)?;
    let details = interface.details()?;

    // App deployments and reconnects should leave a working bus alone.
    if configured(&details.can) {
        if details.is_up {
            return Ok(());
        }
    } else {
        if details.is_up {
            interface.bring_down()?;
        }
        interface.set_can_params(&InterfaceCanParams {
            bit_timing: Some(CanBitTiming {
                bitrate: BITRATE,
                ..Default::default()
            }),
            ctrl_mode: Some(CanCtrlModes::from_mode(CanCtrlMode::Fd, false)),
            restart_ms: Some(RESTART_MS),
            ..Default::default()
        })?;
    }
    interface.bring_up()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reuse_classical_can_with_matching_timing() {
        let mut params = InterfaceCanParams::default();
        assert!(!configured(&params));
        params.bit_timing = Some(CanBitTiming {
            bitrate: BITRATE,
            ..Default::default()
        });
        params.restart_ms = Some(RESTART_MS);
        params.ctrl_mode = Some(CanCtrlModes::from_mode(CanCtrlMode::Fd, false));
        assert!(configured(&params));
        params.restart_ms = Some(0);
        assert!(!configured(&params));
        params.restart_ms = Some(RESTART_MS);
        params.bit_timing.as_mut().unwrap().bitrate = 250_000;
        assert!(!configured(&params));
        params.bit_timing.as_mut().unwrap().bitrate = BITRATE;
        params.ctrl_mode = Some(CanCtrlModes::from_mode(CanCtrlMode::Fd, true));
        assert!(!configured(&params));
    }
}
