// Probe 2b: an HTTP server on a Unix socket. GET /ping answers at once;
// GET /stream sends one line a second, chunked, until the client leaves.
// Exits by itself after 30 minutes so a forgotten one does not linger.
import http from 'node:http'
import fs from 'node:fs'

const sock = process.argv[2]
if (!sock) { console.error('usage: sockserver.mjs <socket path>'); process.exit(2) }
try { fs.unlinkSync(sock) } catch {}
const server = http.createServer((req, res) => {
  if (req.url === '/ping') { res.end('pong\n'); return }
  if (req.url === '/stream') {
    res.writeHead(200, { 'content-type': 'text/plain' })
    let i = 0
    const timer = setInterval(() => res.write(`line ${++i}\n`), 1000)
    req.on('close', () => clearInterval(timer))
    return
  }
  res.statusCode = 404; res.end('no\n')
})
server.listen(sock, () => { fs.chmodSync(sock, 0o600); console.log(`listening ${sock}`) })
setTimeout(() => { server.close(); try { fs.unlinkSync(sock) } catch {}; process.exit(0) }, 30 * 60 * 1000).unref()
