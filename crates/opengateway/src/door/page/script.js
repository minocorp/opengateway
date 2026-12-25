document.documentElement.className = 'js'
const main = document.querySelector('main')
const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
if (zone) document.cookie = `zone=${zone};path=/;max-age=31536000;SameSite=Lax`
document.querySelector('form[data-send]')?.submit()

document.addEventListener('click', async event => {
  const button = event.target.closest('[data-copy]')
  if (!button) return
  try {
    await navigator.clipboard.writeText(button.dataset.copy)
  } catch {
    // Without HTTPS there is no clipboard to write to, only the old command.
    const range = document.createRange()
    range.selectNodeContents(button.previousElementSibling)
    getSelection().removeAllRanges()
    getSelection().addRange(range)
    document.execCommand('copy')
  }
  button.textContent = 'Copied'
  setTimeout(() => (button.textContent = 'Copy'), 2000)
})

document.addEventListener('submit', event => {
  const button = event.target.querySelector('[data-busy]')
  if (!button) return
  if (button.dataset.words) return event.preventDefault()
  button.dataset.words = button.textContent
  button.textContent = button.dataset.busy
})
// A page that the browser kept shows old news and a button that was pressed. Only a page that
// renews itself is loaded again: another may be the answer to a form, which would be sent twice.
addEventListener('pageshow', event => {
  if (!event.persisted) return
  if (main.hasAttribute('data-live')) return location.reload()
  for (const button of main.querySelectorAll('[data-words]')) {
    button.textContent = button.dataset.words
    delete button.dataset.words
  }
})

function vendor() {
  const select = document.getElementById('vendor')
  if (!select) return
  const own = select.value === 'address'
  document.getElementById('called').textContent = own ? '' : select.selectedOptions[0].text
  for (const field of main.querySelectorAll('[data-own], [data-offered]')) {
    field.hidden = field.hasAttribute('data-own') !== own
    for (const input of field.querySelectorAll('input, select')) input.disabled = field.hidden
  }
  document.getElementById('address').required = own
  document.getElementById('own').required = own
  const groups = [...main.querySelectorAll('optgroup')]
  for (const group of groups) group.hidden = group.disabled = group.dataset.vendor !== select.value
  const model = document.getElementById('model')
  if (!own && model.selectedOptions[0]?.parentElement.disabled) {
    model.value = groups.find(group => !group.disabled).firstElementChild.value
  }
}
document.addEventListener('change', event => event.target.id === 'vendor' && vendor())
vendor()

// Only what changed is replaced, so that what is open, focused or typed stays.
function renew(old, next) {
  if (old.nodeName !== next.nodeName) return old.replaceWith(next)
  if (old.nodeType !== 1) {
    if (old.data !== next.data) old.data = next.data
    return
  }
  const kept = name => name === 'open' && old.nodeName === 'DETAILS'
  for (const { name } of [...old.attributes]) {
    if (!next.hasAttribute(name) && !kept(name)) old.removeAttribute(name)
  }
  for (const { name, value } of next.attributes) {
    if (old.getAttribute(name) !== value) old.setAttribute(name, value)
  }
  const children = [...next.childNodes]
  children.forEach((child, at) => {
    let present = old.childNodes[at]
    if ((child.id || present?.id) && present?.id !== child.id) {
      const moved = child.id && [...old.children].find(one => one.id === child.id)
      present = old.insertBefore(moved || child.cloneNode(true), present ?? null)
    }
    if (present) renew(present, child)
    else old.append(child)
  })
  while (old.childNodes.length > children.length) old.lastChild.remove()
}

let seen = Date.now()
let shown = ''
let isLost = false
function lose() {
  isLost = true
  const since = new Date(seen).toTimeString().slice(0, 5)
  const notice = document.createElement('header')
  notice.id = 'lost'
  notice.className = 'act'
  notice.setAttribute('role', 'alert')
  notice.innerHTML =
    '<h1></h1><div class="lead"><p>Your agents may still be working. This page keeps trying.</p></div>'
  notice.firstChild.textContent = `No contact with your server since ${since}.`
  document.title = 'No contact · OpenGateway'
  for (const child of (main.querySelector('.home') ?? main).children) child.hidden = true
  ;(main.querySelector('.home') ?? main).prepend(notice)
}
async function tick() {
  if (document.visibilityState !== 'visible') return
  try {
    const answer = await fetch(location.href, {
      cache: 'no-store',
      redirect: 'manual',
      signal: AbortSignal.timeout(5000)
    })
    // The page itself has to follow: to the plan that was added, or to the sign-in of a proxy.
    if (answer.type === 'opaqueredirect' || answer.status === 401) return location.reload()
    if (!answer.ok) throw answer.status
    const text = await answer.text()
    if (text === shown && !isLost) return void (seen = Date.now())
    const next = new DOMParser().parseFromString(text, 'text/html')
    // Something between here and the server answered in its place.
    if (!next.querySelector('main')) return location.reload()
    seen = Date.now()
    shown = text
    isLost = false
    document.getElementById('lost')?.remove()
    const focused = document.activeElement
    document.title = next.title
    renew(main, next.querySelector('main'))
    if (focused.isConnected) focused.focus({ preventScroll: true })
  } catch {
    if (!isLost && Date.now() - seen >= 10000) lose()
  }
}
if (main.hasAttribute('data-live')) {
  setInterval(tick, 2000)
  document.addEventListener('visibilitychange', tick)
}
