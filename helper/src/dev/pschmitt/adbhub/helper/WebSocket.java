package dev.pschmitt.adbhub.helper;

import java.io.BufferedInputStream;
import java.io.Closeable;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.Base64;
import java.util.Locale;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/** A small blocking WebSocket client (RFC 6455): one reader thread, any number of writers. */
final class WebSocket implements Closeable {
  static final int TEXT = 1;
  static final int BINARY = 2;
  private static final int CLOSE = 8;
  private static final int PING = 9;
  private static final int PONG = 10;
  private static final int CONNECT_MS = 15000;
  /** The hub pings every 45 s: silence for longer means the connection is dead. */
  private static final int READ_MS = 120000;
  private static final int MAX_FRAME = 1024 * 1024;
  private static final SecureRandom RANDOM = new SecureRandom();

  /** The hub refused the upgrade. */
  static final class Refused extends IOException {
    final int status;

    Refused(int status) {
      super("the hub answered with status " + status);
      this.status = status;
    }
  }

  private final Socket socket;
  private final DataInputStream in;
  private final OutputStream out;
  /** Kind of the last message returned by {@link #read}. */
  int kind;

  /** Opens {@code path} on the hub {@code base} ({@code https://host[:port]}). */
  WebSocket(String base, String path, String token) throws IOException {
    URI uri = URI.create(base);
    boolean tls = "https".equals(uri.getScheme());
    int port = uri.getPort() > 0 ? uri.getPort() : tls ? 443 : 80;
    Socket plain = new Socket();
    try {
      plain.connect(new InetSocketAddress(uri.getHost(), port), CONNECT_MS);
      plain.setSoTimeout(CONNECT_MS);
      plain.setTcpNoDelay(true);
      if (tls) {
        SSLSocketFactory f = (SSLSocketFactory) SSLSocketFactory.getDefault();
        SSLSocket s = (SSLSocket) f.createSocket(plain, uri.getHost(), port, true);
        // A bare SSLSocket does not check that the certificate is for this host.
        SSLParameters p = s.getSSLParameters();
        p.setEndpointIdentificationAlgorithm("HTTPS");
        s.setSSLParameters(p);
        s.startHandshake();
        socket = s;
      } else {
        socket = plain;
      }
      in = new DataInputStream(new BufferedInputStream(socket.getInputStream(), 64 * 1024));
      out = socket.getOutputStream();
      handshake(uri.getRawAuthority(), path, token);
      socket.setSoTimeout(READ_MS);
    } catch (IOException | RuntimeException e) {
      plain.close();
      throw e;
    }
  }

  private void handshake(String host, String path, String token) throws IOException {
    byte[] nonce = new byte[16];
    RANDOM.nextBytes(nonce);
    String key = Base64.getEncoder().encodeToString(nonce);
    String req =
        "GET " + path + " HTTP/1.1\r\nHost: " + host
            + "\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: " + key
            + "\r\nAuthorization: Bearer " + token + "\r\n\r\n";
    out.write(req.getBytes(StandardCharsets.US_ASCII));
    out.flush();
    String[] status = line(in).split(" ");
    int code = status.length > 1 ? Integer.parseInt(status[1]) : 0;
    if (code != 101) throw new Refused(code);
    String accept = null;
    for (String l = line(in); !l.isEmpty(); l = line(in)) {
      int colon = l.indexOf(':');
      if (colon > 0 && l.substring(0, colon).trim().toLowerCase(Locale.ROOT).equals("sec-websocket-accept")) {
        accept = l.substring(colon + 1).trim();
      }
    }
    if (!acceptFor(key).equals(accept)) throw new IOException("not a WebSocket answer");
  }

  private static String acceptFor(String key) throws IOException {
    try {
      byte[] sha =
          MessageDigest.getInstance("SHA-1")
              .digest((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").getBytes(StandardCharsets.US_ASCII));
      return Base64.getEncoder().encodeToString(sha);
    } catch (java.security.NoSuchAlgorithmException e) {
      throw new IOException(e);
    }
  }

  private static String line(InputStream in) throws IOException {
    StringBuilder b = new StringBuilder();
    for (int c = in.read(); c != '\n'; c = in.read()) {
      if (c < 0) throw new EOFException();
      if (b.length() > 8192) throw new IOException("header too long");
      if (c != '\r') b.append((char) c);
    }
    return b.toString();
  }

  /** The next message (its kind in {@link #kind}); null when the hub closed the connection. */
  byte[] read() throws IOException {
    byte[] message = null;
    while (true) {
      int b0 = in.read();
      if (b0 < 0) return null;
      int b1 = in.readUnsignedByte();
      if ((b1 & 0x80) != 0) throw new IOException("masked frame from the hub");
      long len = b1 & 0x7f;
      if (len == 126) len = in.readUnsignedShort();
      else if (len == 127) len = in.readLong();
      int have = message == null ? 0 : message.length;
      if (len < 0 || len + have > MAX_FRAME) throw new IOException("frame too large");
      byte[] data = new byte[(int) len];
      in.readFully(data);
      int op = b0 & 0x0f;
      if (op == CLOSE) return null;
      if (op == PING) {
        send(PONG, data, data.length);
        continue;
      }
      if (op == PONG) continue;
      if (op != 0) kind = op;
      if (have == 0) {
        message = data;
      } else {
        byte[] joined = java.util.Arrays.copyOf(message, have + data.length);
        System.arraycopy(data, 0, joined, have, data.length);
        message = joined;
      }
      if ((b0 & 0x80) != 0) return message;
    }
  }

  void sendText(String text) throws IOException {
    byte[] data = text.getBytes(StandardCharsets.UTF_8);
    send(TEXT, data, data.length);
  }

  void sendBinary(byte[] data, int len) throws IOException {
    send(BINARY, data, len);
  }

  private void send(int op, byte[] data, int len) throws IOException {
    int head = len < 126 ? 2 : len < 65536 ? 4 : 10;
    byte[] frame = new byte[head + 4 + len];
    frame[0] = (byte) (0x80 | op);
    if (head == 2) {
      frame[1] = (byte) (0x80 | len);
    } else if (head == 4) {
      frame[1] = (byte) (0x80 | 126);
      frame[2] = (byte) (len >> 8);
      frame[3] = (byte) len;
    } else {
      frame[1] = (byte) (0x80 | 127);
      for (int i = 0; i < 4; i++) frame[6 + i] = (byte) (len >> (24 - 8 * i));
    }
    byte[] mask = new byte[4];
    RANDOM.nextBytes(mask);
    System.arraycopy(mask, 0, frame, head, 4);
    for (int i = 0; i < len; i++) frame[head + 4 + i] = (byte) (data[i] ^ mask[i & 3]);
    synchronized (out) {
      out.write(frame);
      out.flush();
    }
  }

  @Override
  public void close() {
    try {
      socket.close();
    } catch (IOException ignored) {
    }
  }
}
