use embassy_time::Timer;
#[embassy_executor::task]
pub async fn run(mut listen: crate::board::Can) {
    Timer::after_millis(100).await;
    if let Err(err) = listen.init().await {
        error!("can listen init failed");
    }
    Timer::after_millis(100).await;
    if let Err(err) = listen.sleep().await {
        error!("can listen sleep failed")
    }
    core::mem::forget(listen);
}
