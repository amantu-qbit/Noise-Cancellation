//! One question to one service on the system's message bus, which is not worth a library.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_millis(500);

/// Ask RealtimeKit to give a thread of ours a high priority.
pub fn make_high_priority(process: u32, thread: u64, nice: i32) -> io::Result<()> {
    let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok();
    let path = address
        .as_deref()
        .and_then(|address| address.strip_prefix("unix:path="));
    let path = path.and_then(|path| path.split(',').next());
    ask(
        Path::new(path.unwrap_or("/run/dbus/system_bus_socket")),
        process,
        thread,
        nice,
    )
}

fn ask(bus: &Path, process: u32, thread: u64, nice: i32) -> io::Result<()> {
    let mut socket = UnixStream::connect(bus)?;
    socket.set_read_timeout(Some(PATIENCE))?;
    socket.set_write_timeout(Some(PATIENCE))?;
    // The bus knows from the socket who we are, but wants to hear it, in hexadecimal digits of the
    // decimal digits.
    // SAFETY: geteuid has no preconditions and cannot fail.
    let user = unsafe { libc::geteuid() }.to_string();
    let user: String = user.bytes().map(|digit| format!("{digit:02x}")).collect();
    socket.write_all(format!("\0AUTH EXTERNAL {user}\r\n").as_bytes())?;
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    socket.read_line(&mut line)?;
    if !line.starts_with("OK ") {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    socket.get_mut().write_all(b"BEGIN\r\n")?;

    const BUS: &str = "org.freedesktop.DBus";
    let hello = Call {
        service: BUS,
        path: "/org/freedesktop/DBus",
        method: "Hello",
    };
    hello.send(&mut socket, 1, "", &[])?;
    const KIT: &str = "org.freedesktop.RealtimeKit1";
    let raise = Call {
        service: KIT,
        path: "/org/freedesktop/RealtimeKit1",
        method: "MakeThreadHighPriorityWithPID",
    };
    let mut body = Vec::new();
    body.extend((process as u64).to_le_bytes());
    body.extend(thread.to_le_bytes());
    body.extend(nice.to_le_bytes());
    raise.send(&mut socket, 2, "tti", &body)
}

/// A method of a service whose main interface has the name of the service.
struct Call<'a> {
    service: &'a str,
    path: &'a str,
    method: &'a str,
}

impl Call<'_> {
    /// Send the call as number `serial` and wait until it has been done.
    fn send(
        &self,
        socket: &mut BufReader<UnixStream>,
        serial: u32,
        signature: &str,
        body: &[u8],
    ) -> io::Result<()> {
        let mut fields = Vec::new();
        for (code, kind, value) in [
            (1, b'o', self.path),
            (2, b's', self.service),
            (3, b's', self.method),
            (6, b's', self.service),
        ] {
            pad(&mut fields, 8);
            fields.extend([code, 1, kind, 0]);
            fields.extend((value.len() as u32).to_le_bytes());
            fields.extend(value.as_bytes());
            fields.push(0);
        }
        pad(&mut fields, 8);
        fields.extend([8, 1, b'g', 0, signature.len() as u8]);
        fields.extend(signature.as_bytes());
        fields.push(0);

        // Little endian, a method call, no flags, version 1.
        let mut message = vec![b'l', 1, 0, 1];
        message.extend((body.len() as u32).to_le_bytes());
        message.extend(serial.to_le_bytes());
        message.extend((fields.len() as u32).to_le_bytes());
        message.extend(fields);
        pad(&mut message, 8);
        message.extend(body);
        socket.get_mut().write_all(&message)?;
        loop {
            if let Some(done) = Self::answer(socket, serial)? {
                return if done {
                    Ok(())
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                };
            }
        }
    }

    /// Read a message. If it is the answer to the call `serial`, tell whether it is a good one.
    fn answer(socket: &mut BufReader<UnixStream>, serial: u32) -> io::Result<Option<bool>> {
        let mut head = [0; 16];
        socket.read_exact(&mut head)?;
        let number = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| head[at + i]));
        let (body, fields) = (number(4) as usize, number(12) as usize);
        if head[0] != b'l' || body.max(fields) > 1 << 20 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut rest = vec![0; fields.next_multiple_of(8) + body];
        socket.read_exact(&mut rest)?;
        // The field that names the call: its code, the signature of a number, the number.
        let field = [&[5, 1, b'u', 0][..], &serial.to_le_bytes()].concat();
        let ours = rest[..fields].chunks(4).collect::<Vec<_>>();
        let ours = ours.windows(2).any(|pair| pair.concat() == field);
        Ok(match head[1] {
            2 if ours => Some(true),
            3 if ours => Some(false),
            _ => None,
        })
    }
}

/// Fill up to a multiple of `size`.
fn pad(bytes: &mut Vec<u8>, size: usize) {
    bytes.resize(bytes.len().next_multiple_of(size), 0);
}
