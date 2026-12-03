import { createServer, type Server } from 'node:http'
import { connect } from 'node:net'
import { expect, test } from './fixtures'

// The mail catcher's inbox with a hostile HTML mail: scripts, a remote
// image, a remote stylesheet and font, a form and a <meta refresh>, all
// aimed at a local trap server. In the HTML view none of it may run or
// reach the trap (sandbox + the route's own Content-Security-Policy).

/** Sends `data` (headers and body) over SMTP to the catcher on `port`. */
function sendMail(port: number, data: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const socket = connect(port, '127.0.0.1')
    const commands = ['EHLO e2e', 'MAIL FROM:<odoo@shop.test>', 'RCPT TO:<admin@shop.test>', 'DATA', `${data}\r\n.`, 'QUIT']
    let buffer = ''
    socket.setEncoding('utf8')
    socket.on('data', (chunk: string) => {
      buffer += chunk
      // One command per complete reply (the last line of a reply has a space after the code).
      while (/^\d{3} .*\r\n/m.test(buffer)) {
        const end = buffer.search(/^\d{3} .*\r\n/m)
        const line = buffer.slice(end, buffer.indexOf('\r\n', end))
        buffer = buffer.slice(buffer.indexOf('\r\n', end) + 2)
        if (!/^[23]/.test(line)) {
          reject(new Error(`SMTP refused: ${line}`))
          socket.destroy()
          return
        }
        const next = commands.shift()
        if (next === undefined) {
          socket.end()
          resolve()
          return
        }
        socket.write(`${next}\r\n`)
      }
    })
    socket.on('error', reject)
  })
}

function hostileMail(trap: string): string {
  const html = `<html><head>
<meta http-equiv="refresh" content="0;url=${trap}/refresh">
<link rel="stylesheet" href="${trap}/style.css">
<style>@font-face { font-family: x; src: url(${trap}/font.woff) } body { background: url(${trap}/background.png) }</style>
<script>fetch('${trap}/script'); document.title = 'script ran'</script>
</head><body>
<p id="inert">Inert body text</p>
<img src="${trap}/image.png" alt="remote">
<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" alt="inline">
<form action="${trap}/form" method="post"><input name="secret" value="1"><button type="submit">Send form</button></form>
<a href="${trap}/popup" target="_blank">Popup link</a>
<iframe src="${trap}/frame"></iframe>
<img src="x" onerror="fetch('${trap}/onerror')">
</body></html>`
  return [
    'From: My Company <noreply@shop.test>',
    'To: admin@shop.test',
    'Subject: Hostile HTML',
    'MIME-Version: 1.0',
    'Content-Type: text/html; charset=utf-8',
    '',
    html.replace(/\n/g, '\r\n'),
  ].join('\r\n')
}

let trap: Server
let trapUrl = ''
const hits: string[] = []

function auth(token: string) {
  return { Authorization: `Bearer ${token}`, 'X-OdHive': '1' }
}

test.beforeAll(async () => {
  trap = createServer((req, res) => {
    hits.push(req.url ?? '')
    res.end('trap')
  })
  await new Promise<void>((resolve) => trap.listen(0, '127.0.0.1', resolve))
  const address = trap.address()
  if (address === null || typeof address === 'string') throw new Error('no trap port')
  trapUrl = `http://127.0.0.1:${address.port}`
})

test.afterAll(async ({ request, e2e }) => {
  const headers = auth(e2e.token)
  await request.delete(`${e2e.baseURL}/api/v1/projects/shop/mail`, { headers })
  await request.put(`${e2e.baseURL}/api/v1/projects/shop/mail-settings`, { headers, data: { catch: false } })
  await new Promise((resolve) => trap.close(resolve))
})

test('HTML mail renders inert in the inbox', async ({ page, request, e2e, signIn }) => {
  const headers = auth(e2e.token)
  const put = await request.put(`${e2e.baseURL}/api/v1/projects/shop/mail-settings`, { headers, data: { catch: true } })
  expect(put.status(), await put.text()).toBe(200)
  const list = await request.get(`${e2e.baseURL}/api/v1/projects/shop/mail`, { headers })
  const { port } = (await list.json()) as { port: number }
  expect(port).toBeGreaterThan(0)

  await signIn()
  await page.goto('/projects/shop/mail')
  await expect(page.getByRole('switch', { name: "Catch this project's mail" })).toBeChecked()

  // Arrives live over the WebSocket.
  await sendMail(port, hostileMail(trapUrl))
  const messages = page.getByRole('region', { name: 'Messages' })
  await messages.getByRole('button', { name: /Hostile HTML/ }).click()

  // Text first: markup shown as text.
  const reader = page.getByRole('region', { name: 'Message' })
  await expect(reader.getByRole('heading', { name: 'Hostile HTML' })).toBeVisible()
  await expect(reader.locator('iframe')).toHaveCount(0)

  await reader.getByRole('tab', { name: 'HTML' }).click()
  const frameElement = reader.locator('iframe[title="HTML of the message"]')
  await expect(frameElement).toHaveAttribute('sandbox', '')
  const frame = page.frameLocator('iframe[title="HTML of the message"]')
  await expect(frame.locator('#inert')).toHaveText('Inert body text')

  // A form in a sandbox without allow-forms never submits; the popup link opens nothing.
  await frame.getByRole('button', { name: 'Send form' }).click()
  await frame.getByRole('link', { name: 'Popup link' }).click()
  // Long enough for a refresh, a script or a fetch to have happened.
  await page.waitForTimeout(1500)

  expect(hits).toEqual([])
  await expect(frame.locator('#inert')).toHaveText('Inert body text')
  expect(page.context().pages()).toHaveLength(1)
  await expect(page).toHaveTitle('shop mail · OdHive')
  await expect(page).toHaveURL(/\/projects\/shop\/mail$/)
})
