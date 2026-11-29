#[embassy_executor::task]
pub async fn run(mut listen: crate::board::Can) {
    if let Err(err) = listen.sleep().await {
        error!("can listen sleep failed")
    }
}
