//! A small client of the sound server on Linux. PulseAudio and PipeWire speak the same protocol;
//! the crate `pulseaudio` knows its messages, this module when to send them.
//!
//! Every stream has a connection and a thread of its own, which waits for the server, copies, and
//! waits again. That costs a tenth of what one event loop for everything costs, the thread can be
//! given a high priority, and closing a stream is closing its connection: a server that hangs
//! holds up nobody.

use crate::clock;
use crate::priority;
use pulseaudio::protocol::{self, Command, CommandReply, CommandTag, ProtocolError};
use std::ffi::{CStr, CString};
use std::io::{BufReader, Error, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

pub type Result<T> = std::result::Result<T, ProtocolError>;

/// The name under which the server knows us.
pub const NAME: &CStr = c"Quell";

/// The name of the output that the Quell microphone listens to.
pub const SINK: &str = "quell_sink";

/// The longest that a healthy server takes to answer.
const PATIENCE: Duration = Duration::from_secs(3);

/// Seconds after which a line for questions is replaced. When programs come and go at the moment in
/// which another device becomes the default, PipeWire sometimes tells nobody who was there before,
/// and goes on giving them the old answer. A new line always knows.
const AGE: f64 = 10.0;

/// The channel of messages that are not sound.
const CONTROL: u32 = u32::MAX;

/// Bytes of the cookie that a server expects.
const COOKIE: usize = 256;

/// Bytes that go to the server or come from it at a time, at the most.
const ROOM: usize = 1 << 16;

/// A line to the server on which one question is asked at a time, or a stream runs.
pub struct Connection {
    socket: BufReader<UnixStream>,
    version: u16,
    questions: u32,
}

impl Connection {
    pub fn open() -> Result<Self> {
        let variable = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let socket = sockets(variable)
            .into_iter()
            .find_map(|path| UnixStream::connect(path).ok());
        let socket = socket.ok_or_else(|| Error::from(ErrorKind::NotFound))?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        let mut connection = Self {
            socket: BufReader::with_capacity(ROOM, socket),
            version: protocol::MAX_VERSION,
            questions: 0,
        };
        let reply: protocol::AuthReply = connection.ask(Command::Auth(protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie(variable),
        }))?;
        connection.version = reply.version.min(protocol::MAX_VERSION);
        let mut names = protocol::Props::new();
        names.set(protocol::Prop::ApplicationName, NAME);
        names.set(protocol::Prop::ApplicationIconName, c"quell");
        names.set(
            protocol::Prop::ApplicationProcessId,
            text(&std::process::id().to_string()),
        );
        let _: protocol::SetClientNameReply = connection.ask(Command::SetClientName(names))?;
        Ok(connection)
    }

    /// Ask for something that is answered with a record.
    pub fn ask<R: CommandReply>(&mut self, command: Command) -> Result<R> {
        let version = self.version;
        self.send(command, |body| {
            protocol::TagStructReader::new(body, version).read()
        })
    }

    /// Ask for something that is answered with a nod.
    pub fn tell(&mut self, command: Command) -> Result<()> {
        self.send(command, |_| Ok(()))
    }

    fn send<R>(
        &mut self,
        command: Command,
        read: impl FnOnce(&mut &[u8]) -> Result<R>,
    ) -> Result<R> {
        self.questions += 1;
        let question = self.questions;
        protocol::write_command_message(self.socket.get_mut(), question, &command, self.version)?;
        loop {
            let descriptor = protocol::read_descriptor(&mut self.socket)?;
            let mut message = vec![0; descriptor.length as usize];
            self.socket.read_exact(&mut message)?;
            if descriptor.channel != CONTROL {
                continue;
            }
            let body = &mut message.as_slice();
            let mut head = protocol::TagStructReader::new(body, self.version);
            let (tag, answered) = (head.read_enum::<CommandTag>()?, head.read_u32()?);
            // News that nobody asked for may come in between.
            match tag {
                CommandTag::Error if answered == question => {
                    return Err(ProtocolError::ServerError(head.read_enum()?))
                }
                CommandTag::Reply if answered == question => return read(body),
                _ => {}
            }
        }
    }
}

/// A line for questions, which is kept from one to the next, with the time when it was opened.
#[derive(Default)]
pub struct Line(Mutex<Option<(Connection, f64)>>);

impl Line {
    /// Have `ask` put questions to the server.
    pub fn ask<T>(&self, ask: impl Fn(&mut Connection) -> Result<T>) -> Result<T> {
        let mut line = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = clock::now();
        if let Some((mut server, opened)) = line.take().filter(|(_, opened)| now - opened < AGE) {
            let answer = ask(&mut server);
            // Even that there is no such thing is an answer. Without one the server may have been
            // started anew.
            if matches!(answer, Ok(_) | Err(ProtocolError::ServerError(_))) {
                *line = Some((server, opened));
                return answer;
            }
        }
        let (server, _) = line.insert((Connection::open()?, now));
        ask(server)
    }

    /// Ask the next question on a new line, since something depends on the answer.
    pub fn renew(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Whether the server is PipeWire, which does some things in another way than PulseAudio.
pub fn is_pipewire(server: &protocol::ServerInfo) -> bool {
    let name = server.server_name.as_deref().unwrap_or_default();
    name.to_string_lossy().contains("PipeWire")
}

/// Where the server may listen, the likeliest place first. `variable` looks up a variable of the
/// environment.
fn sockets(variable: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let user = unsafe { libc::getuid() };
    let servers = variable("PULSE_SERVER").unwrap_or_default();
    let named = servers.split_whitespace().map(|server| {
        // The id of a computer may stand in front, in braces.
        let address = server.rsplit('}').next().unwrap_or_default();
        PathBuf::from(address.strip_prefix("unix:").unwrap_or(address))
    });
    // Servers on other computers are left aside.
    let named = named.filter(|path| path.is_absolute());
    let folder = |name, socket| variable(name).map(|folder| Path::new(&folder).join(socket));
    named
        .chain(folder("PULSE_RUNTIME_PATH", "native"))
        .chain(folder("XDG_RUNTIME_DIR", "pulse/native"))
        .chain([PathBuf::from(format!("/run/user/{user}/pulse/native"))])
        .collect()
}

/// What shows a server that we belong to its user. It knows that from the socket as well, but
/// insists on something of the right length.
fn cookie(variable: impl Fn(&str) -> Option<String>) -> Vec<u8> {
    let folder = |name, file| variable(name).map(|folder| Path::new(&folder).join(file));
    let places = [
        folder("PULSE_COOKIE", ""),
        folder("XDG_CONFIG_HOME", "pulse/cookie"),
        folder("HOME", ".config/pulse/cookie"),
        folder("HOME", ".pulse-cookie"),
    ];
    let cookie = places
        .into_iter()
        .flatten()
        .find_map(|path| std::fs::read(path).ok());
    let mut cookie = cookie.unwrap_or_default();
    cookie.resize(COOKIE, 0);
    cookie
}

/// A string for the server. What follows a zero byte is lost, but no name has one.
pub fn text(text: &str) -> CString {
    CString::new(text.split('\0').next().unwrap_or_default()).unwrap_or_default()
}

/// How a stream is laid out.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub rate: u32,
    pub channels: protocol::ChannelMap,
    /// The time between two blocks.
    pub period: Duration,
}

impl Layout {
    fn spec(&self) -> protocol::SampleSpec {
        protocol::SampleSpec {
            format: protocol::SampleFormat::Float32Le,
            channels: self.channels.num_channels(),
            sample_rate: self.rate,
        }
    }

    fn volume(&self) -> protocol::ChannelVolume {
        protocol::ChannelVolume::norm(self.channels.num_channels())
    }

    /// Bytes of a frame.
    fn frame(&self) -> usize {
        4 * self.channels.num_channels() as usize
    }

    /// Bytes that sound of this length has.
    fn bytes(&self, time: Duration) -> u32 {
        let frames = (self.rate as f64 * time.as_secs_f64()).round() as usize;
        (frames.max(1) * self.frame()) as u32
    }

    /// Bytes of sound that are handled at a time. No frame is cut in two.
    fn room(&self) -> usize {
        ROOM / self.frame() * self.frame()
    }
}

/// Why a stream has ended by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Its device is gone.
    Killed,
    /// The connection to the server is.
    Disconnected,
}

/// A running stream. It ends when this is dropped.
pub struct Stream {
    socket: UnixStream,
    closed: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.closed.store(true, Relaxed);
        // Ends the wait of the thread, which does nothing longer than copy a block.
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The server remembers under the id what a person does to a stream in the mixer, and without one
/// under our name. Then all streams would have the same memory: who turns down what he hears of
/// himself would be turned down in every call as well.
fn properties(name: &CStr) -> protocol::Props {
    let mut properties = protocol::Props::new();
    properties.set(protocol::Prop::MediaName, name);
    let id = format!("quell: {}", name.to_string_lossy());
    properties.set(protocol::Prop::ApplicationId, text(&id));
    properties
}

/// Never moved to another device behind our back, which knows better what to do when one is gone.
/// Never muted in the beginning, even if somebody has done that once: nobody would think of it in
/// the next call. The volume is a part of the one that the device has, or some servers would turn
/// that up as well.
const FLAGS: protocol::stream::StreamFlags = protocol::stream::StreamFlags {
    start_corked: false,
    no_remap_channels: false,
    no_remix_channels: false,
    fix_format: false,
    fix_rate: false,
    fix_channels: false,
    no_move: true,
    variable_rate: false,
    peak_detect: false,
    start_muted: Some(false),
    adjust_latency: true,
    early_requests: false,
    no_inhibit_auto_suspend: false,
    fail_on_suspend: false,
    relative_volume: true,
    passthrough: false,
};

impl Connection {
    /// Record from the source with the name `source`. `take` gets the samples of every block,
    /// interleaved.
    pub fn record(
        mut self,
        source: &CStr,
        name: &CStr,
        layout: Layout,
        mut take: impl FnMut(&[u8]) + Send + 'static,
        ended: impl FnOnce(End) + Send + 'static,
    ) -> Result<Stream> {
        let command = Command::CreateRecordStream(protocol::RecordStreamParams {
            sample_spec: layout.spec(),
            channel_map: layout.channels,
            source_name: Some(source.into()),
            buffer_attr: protocol::stream::BufferAttr {
                // A second's worth, so that a moment without the processor costs nothing.
                max_length: layout.rate * layout.frame() as u32,
                fragment_size: layout.bytes(layout.period),
                ..Default::default()
            },
            flags: FLAGS,
            cvolume: Some(layout.volume()),
            props: properties(name),
            ..Default::default()
        });
        let _: protocol::CreateRecordStreamReply = self.ask(command)?;
        run(self, name, layout, ended, move |message, _| {
            if let Message::Sound(bytes) = message {
                take(bytes);
            }
            Ok(())
        })
    }

    /// Play to the sink with the name `sink`, at `full` volume or at the one that the server
    /// remembers. `fill` writes the samples of every block, interleaved.
    pub fn play(
        mut self,
        sink: &CStr,
        name: &CStr,
        full: bool,
        layout: Layout,
        mut fill: impl FnMut(&mut [f32]) + Send + 'static,
        ended: impl FnOnce(End) + Send + 'static,
    ) -> Result<Stream> {
        let command = Command::CreatePlaybackStream(protocol::PlaybackStreamParams {
            sample_spec: layout.spec(),
            channel_map: layout.channels,
            sink_name: Some(sink.into()),
            buffer_attr: protocol::stream::BufferAttr {
                // The device plays one block while two wait. How servers share out what they are
                // given depends on the least that they may ask for: if that were a whole block,
                // PulseAudio would run the device in steps of half a millisecond.
                target_length: layout.bytes(3 * layout.period),
                minimum_request_length: layout.bytes(layout.period / 2),
                // Start at once, and go on after a gap: what is late is worth nothing.
                pre_buffering: 0,
                ..Default::default()
            },
            flags: FLAGS,
            cvolume: full.then(|| layout.volume()),
            props: properties(name),
            ..Default::default()
        });
        let reply: protocol::CreatePlaybackStreamReply = self.ask(command)?;
        let most = layout.room();
        let mut samples = vec![0.0; most / 4];
        let mut message = Vec::with_capacity(protocol::DESCRIPTOR_SIZE + most);
        let mut answer = move |mut wanted: usize, socket: &mut UnixStream| -> Result<()> {
            while wanted > 0 {
                let samples = &mut samples[..wanted.min(most) / 4];
                wanted -= wanted.min(most);
                fill(samples);
                message.clear();
                let descriptor = protocol::Descriptor {
                    length: 4 * samples.len() as u32,
                    channel: reply.channel,
                    offset: 0,
                    flags: protocol::DescriptorFlags::empty(),
                };
                protocol::write_descriptor(&mut message, &descriptor)?;
                message.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
                socket.write_all(&message)?;
            }
            Ok(())
        };
        answer(reply.requested_bytes as usize, self.socket.get_mut())?;
        run(
            self,
            name,
            layout,
            ended,
            move |message, socket| match message {
                Message::Request(bytes) => answer(bytes, socket),
                Message::Sound(_) => Ok(()),
            },
        )
    }
}

/// What a stream hears from the server.
enum Message<'a> {
    Sound(&'a [u8]),
    /// So many bytes are wanted.
    Request(usize),
}

/// Hand everything the server says to `react`, on a thread with a high priority, until the stream
/// is closed from either side.
fn run(
    mut connection: Connection,
    name: &CStr,
    layout: Layout,
    ended: impl FnOnce(End) + Send + 'static,
    mut react: impl FnMut(Message, &mut UnixStream) -> Result<()> + Send + 'static,
) -> Result<Stream> {
    let socket = connection.socket.get_ref().try_clone()?;
    let closed = Arc::new(AtomicBool::new(false));
    let on_purpose = closed.clone();
    // Sound that does not come is noticed elsewhere; a stream may rest for hours.
    socket.set_read_timeout(None)?;
    let thread = thread::Builder::new()
        .name(name.to_string_lossy().into_owned())
        .spawn(move || {
            priority::raise();
            let mut buffer = vec![0; layout.room()];
            let end = loop {
                match listen(&mut connection, &mut buffer, &mut react) {
                    Ok(None) => {}
                    Ok(Some(end)) => break end,
                    Err(_) => break End::Disconnected,
                }
            };
            if !on_purpose.load(Relaxed) {
                ended(end);
            }
        })?;
    Ok(Stream {
        socket,
        closed,
        thread: Some(thread),
    })
}

fn listen(
    connection: &mut Connection,
    buffer: &mut [u8],
    react: &mut impl FnMut(Message, &mut UnixStream) -> Result<()>,
) -> Result<Option<End>> {
    let Connection {
        socket, version, ..
    } = connection;
    let descriptor = protocol::read_descriptor(socket)?;
    let mut left = descriptor.length as usize;
    if descriptor.channel != CONTROL {
        while left > 0 {
            let room = left.min(buffer.len());
            let part = &mut buffer[..room];
            socket.read_exact(part)?;
            left -= part.len();
            react(Message::Sound(part), socket.get_mut())?;
        }
        return Ok(None);
    }
    let message = buffer.get_mut(..left);
    let message =
        message.ok_or_else(|| ProtocolError::Invalid("a message of absurd length".into()))?;
    socket.read_exact(message)?;
    let mut message = &*message;
    let mut body = protocol::TagStructReader::new(&mut message, *version);
    let (tag, _) = (body.read_enum::<CommandTag>()?, body.read_u32()?);
    match tag {
        CommandTag::Request => {
            let request: protocol::Request = body.read()?;
            react(Message::Request(request.length as usize), socket.get_mut())?;
            Ok(None)
        }
        CommandTag::PlaybackStreamKilled | CommandTag::RecordStreamKilled => Ok(Some(End::Killed)),
        _ => Ok(None),
    }
}

/// A line to a server that exists only in tests. `answer` gets every question with its number, and
/// writes the reply.
#[cfg(test)]
pub fn pretend(
    mut answer: impl FnMut(Command, u32, &mut UnixStream) + Send + 'static,
) -> Connection {
    let (socket, server) = UnixStream::pair().unwrap();
    let version = protocol::MAX_VERSION;
    thread::spawn(move || {
        let mut server = BufReader::new(server);
        while let Ok((question, command)) = protocol::read_command_message(&mut server, version) {
            answer(command, question, server.get_mut());
        }
    });
    Connection {
        socket: BufReader::with_capacity(ROOM, socket),
        version,
        questions: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::mpsc::channel;

    #[test]
    fn the_server_is_looked_for_where_it_may_be() {
        let paths = |variables: &[(&str, &str)]| {
            let variable = |name: &str| {
                let found = variables.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| value.to_string())
            };
            let mut paths = sockets(variable);
            let last = paths.pop().unwrap();
            assert!(last.starts_with("/run/user") && last.ends_with("pulse/native"));
            paths
        };
        assert!(paths(&[]).is_empty());
        let folder = ("XDG_RUNTIME_DIR", "/run/user/7");
        assert_eq!(paths(&[folder]), [Path::new("/run/user/7/pulse/native")]);
        assert_eq!(
            paths(&[("PULSE_RUNTIME_PATH", "/a")]),
            [Path::new("/a/native")]
        );
        let servers = "{0abc}unix:/b/native tcp:other.example /c/native";
        assert_eq!(
            paths(&[folder, ("PULSE_SERVER", servers)]),
            ["/b/native", "/c/native", "/run/user/7/pulse/native"].map(Path::new)
        );
    }

    #[test]
    fn a_line_is_used_again_until_it_is_old() {
        let questions = |age: f64| {
            let (heard, questions) = channel();
            let server = pretend(move |command, question, line| {
                heard.send(command).unwrap();
                let info = protocol::ServerInfo::default();
                protocol::write_reply_message(line, question, &info, protocol::MAX_VERSION)
                    .unwrap();
            });
            let line = Line(Mutex::new(Some((server, clock::now() - age))));
            for _ in 0..2 {
                // Where the line is old, this asks the server of this computer, or nobody.
                let _ =
                    line.ask(|server| server.ask::<protocol::ServerInfo>(Command::GetServerInfo));
            }
            questions.try_iter().count()
        };
        assert_eq!(questions(0.0), 2);
        assert_eq!(questions(AGE), 0);
    }

    #[test]
    fn a_stream_begins_to_be_heard_whatever_the_server_remembers() {
        let layout = Layout {
            rate: 48_000,
            channels: protocol::ChannelMap::stereo(),
            period: Duration::from_millis(10),
        };
        let (asked, questions) = channel();
        let server = || {
            let asked = asked.clone();
            pretend(move |command, question, server| {
                asked.send(command).unwrap();
                let refused = Command::Error(protocol::PulseError::NoEntity);
                let version = protocol::MAX_VERSION;
                protocol::write_command_message(server, question, &refused, version).unwrap();
            })
        };
        let recording = server().record(c"mic", c"Microphone", layout, |_| {}, |_| {});
        assert!(recording.is_err());
        for (name, full) in [(c"For calls", true), (c"For oneself", false)] {
            let stream = server().play(c"cable", name, full, layout, |_| {}, |_| {});
            assert!(stream.is_err());
        }
        let mut memories = HashSet::new();
        // Only what a person hears himself is as loud as he has made it.
        for full in [true, true, false] {
            let (flags, volume, properties) = match questions.recv().unwrap() {
                Command::CreateRecordStream(asked) => (asked.flags, asked.cvolume, asked.props),
                Command::CreatePlaybackStream(asked) => (asked.flags, asked.cvolume, asked.props),
                other => panic!("{other:?}"),
            };
            assert_eq!(flags.start_muted, Some(false));
            assert!(flags.relative_volume, "the device is not touched");
            let volume = volume.map(|volume| volume.channels().to_vec());
            assert_eq!(volume, full.then(|| vec![protocol::Volume::NORM; 2]));
            let id = properties.get(protocol::Prop::ApplicationId);
            memories.insert(id.unwrap().to_vec());
        }
        assert_eq!(memories.len(), 3, "each has its own");
    }

    #[test]
    fn no_frame_is_cut_in_two() {
        // An interface with many channels at a high rate, whose blocks are larger than the room.
        let layout = Layout {
            rate: 96_000,
            channels: protocol::ChannelMap::new([protocol::ChannelPosition::Mono; 18]),
            period: Duration::from_millis(10),
        };
        let (socket, mut server) = UnixStream::pair().unwrap();
        let sound: Vec<u8> = (0..layout.bytes(layout.period)).map(|i| i as u8).collect();
        assert!(sound.len() > ROOM);
        let sent = sound.clone();
        let server = thread::spawn(move || {
            let descriptor = protocol::Descriptor {
                length: sent.len() as u32,
                channel: 0,
                offset: 0,
                flags: protocol::DescriptorFlags::empty(),
            };
            protocol::write_descriptor(&mut server, &descriptor).unwrap();
            server.write_all(&sent).unwrap();
        });
        let mut connection = Connection {
            socket: BufReader::with_capacity(ROOM, socket),
            version: protocol::MAX_VERSION,
            questions: 0,
        };
        let mut heard = Vec::new();
        let mut react = |message: Message, _: &mut UnixStream| {
            if let Message::Sound(part) = message {
                assert_eq!(part.len() % layout.frame(), 0);
                heard.extend_from_slice(part);
            }
            Ok(())
        };
        let mut buffer = vec![0; layout.room()];
        assert_eq!(
            listen(&mut connection, &mut buffer, &mut react).unwrap(),
            None
        );
        assert!(heard == sound);
        server.join().unwrap();
    }

    #[test]
    fn the_cookie_has_the_right_length_even_if_there_is_none() {
        let folder = std::env::temp_dir().join(format!("quell-test-cookie-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("pulse")).unwrap();
        let home =
            |name: &str| (name == "XDG_CONFIG_HOME").then(|| folder.to_string_lossy().into_owned());
        assert_eq!(cookie(home), [0; COOKIE]);
        std::fs::write(folder.join("pulse/cookie"), [7; COOKIE]).unwrap();
        assert_eq!(cookie(home), [7; COOKIE]);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
