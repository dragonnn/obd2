use types::pids::PidTrait;
use types::{PidKind, pids};

use super::{Obd2Context, Obd2Event, Obd2PidSets};

#[derive(Default)]
pub struct DebugContext {
    pid: Option<PidKind>,
}

impl super::Obd2StateDebugActions for super::Obd2StateDebugActionContext<'_> {
    async fn on_enter(&mut self) {
        if let Some(Obd2Event::SelectSet(Obd2PidSets::Debug(pid))) = self.triggering_event() {
            self.local.pid = Some(*pid);
            info!(?pid, "obd2 debug enter");
        }
        self.obd2.wake().await;
        self.obd2.disable_obd2_pid_periods();
    }
    async fn read(&mut self) {
        if let Some(pid) = self.local.pid {
            match pid {
                PidKind::BmsPid => self.poll_debug::<pids::BmsPid>().await,
                PidKind::IceTemperaturePid => self.poll_debug::<pids::IceTemperaturePid>().await,
                PidKind::IceFuelRatePid => self.poll_debug::<pids::IceFuelRatePid>().await,
                PidKind::VehicleSpeedPid => self.poll_debug::<pids::VehicleSpeedPid>().await,
                PidKind::AcPid => self.poll_debug::<pids::AcPid>().await,
                PidKind::HybridDcDcPid => self.poll_debug::<pids::HybridDcDcPid>().await,
                PidKind::IcuPid => self.poll_debug::<pids::IcuPid>().await,
                PidKind::Icu2Pid => self.poll_debug::<pids::Icu2Pid>().await,
                PidKind::Icu3Pid => self.poll_debug::<pids::Icu3Pid>().await,
                PidKind::Icu1Smk => self.poll_debug::<pids::Icu1Smk>().await,
                PidKind::IceEnginePid => self.poll_debug::<pids::IceEnginePid>().await,
                PidKind::TransaxlePid => self.poll_debug::<pids::TransaxlePid>().await,
                PidKind::OnBoardChargerPid => self.poll_debug::<pids::OnBoardChargerPid>().await,
            }
        }
    }
}

impl Obd2Context {
    async fn poll_debug<P: PidTrait + 'static>(&mut self) {
        let mut frames = Vec::new();
        if let Some(result) = self.obd2.handle_type::<P>(Some(&mut frames)).await {
            let success = result.is_ok();
            self.app_context.update_obd2_pid(result, Some(frames)).await;
            self.app_context.notify_obd2_pids_refreshed();
            if success {
                tokio::time::sleep(super::PID_GAP).await;
            }
        }
    }
}
