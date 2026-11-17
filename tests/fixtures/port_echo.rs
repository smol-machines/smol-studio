//! Static Linux image entrypoint for the ignored create-port regression.
//! Compile for the guest's musl target and package as /echo with Entrypoint ["/echo"].
use std::{
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
};
fn main() {
    let tcp = TcpListener::bind("0.0.0.0:8080").unwrap();
    let udp = UdpSocket::bind("0.0.0.0:8080").unwrap();
    std::thread::spawn(move || {
        let mut bytes = [0; 65536];
        loop {
            let (size, peer) = udp.recv_from(&mut bytes).unwrap();
            udp.send_to(&bytes[..size], peer).unwrap();
        }
    });
    for stream in tcp.incoming() {
        let mut stream = stream.unwrap();
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            while let Ok(size) = stream.read(&mut bytes) {
                if size == 0 || stream.write_all(&bytes[..size]).is_err() {
                    break;
                }
            }
        });
    }
}
