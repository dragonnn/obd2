use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use socketcan::tokio::CanSocket;

#[cfg(feature = "board-kms")]
mod link;
pub mod listen;
pub mod obd2;

fn open_socket(interface: &str) -> io::Result<CanSocket> {
    let socket = CanSocket::open(interface)?;
    // SocketCAN 4.0 opens a raw socket without close-on-exec. Child processes
    // must not keep the CAN listener alive after the dashboard exits.
    // SAFETY: socket owns the descriptor until after fcntl returns.
    let fd = unsafe { BorrowedFd::borrow_raw(socket.as_raw_fd()) };
    rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::CLOEXEC)?;
    Ok(socket)
}
