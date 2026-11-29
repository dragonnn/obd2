#[embassy_executor::task]
pub async fn run(mut obd2: crate::board::Can) {
    info!("obd2 task");
    if let Err(err) = obd2.sleep().await {
        error!("can obd2 sleep failed")
    }
}
