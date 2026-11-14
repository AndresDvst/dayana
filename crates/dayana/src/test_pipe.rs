//! Solo pruebas: un extremo de `UnixStream::pair()` como socket zbus ya autenticado, para servir
//! y llamar D-Bus en el proceso sin bus (CLAUDE.md §4). zbus no trae `p2p` en este proyecto.
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use zbus::connection::socket::{ReadHalf, Socket, Split, WriteHalf};
use zbus::export::async_trait::async_trait;

pub(crate) const GUID: &str = "0123456789abcdef0123456789abcdef";

#[derive(Debug)]
pub(crate) struct Pipe(pub(crate) UnixStream);

#[derive(Debug)]
pub(crate) struct PipeRead(OwnedReadHalf);

#[derive(Debug)]
pub(crate) struct PipeWrite(OwnedWriteHalf);

impl Socket for Pipe {
    type ReadHalf = PipeRead;
    type WriteHalf = PipeWrite;

    fn split(self) -> Split<PipeRead, PipeWrite> {
        let (read, write) = self.0.into_split();
        Split::new(PipeRead(read), PipeWrite(write))
    }
}

#[async_trait]
impl ReadHalf for PipeRead {
    async fn recvmsg(&mut self, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
        Ok((self.0.read(buf).await?, vec![]))
    }
}

#[async_trait]
impl WriteHalf for PipeWrite {
    async fn sendmsg(&mut self, buf: &[u8], _fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
        self.0.write(buf).await
    }

    async fn close(&mut self) -> io::Result<()> {
        self.0.shutdown().await
    }
}
