import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process'
import { existsSync } from 'node:fs'
import path from 'node:path'
import { app } from 'electron'
import type { OcrPixels } from './ocr-image'
import { relicThemeMask, type WfThemeId } from './wfinfo-theme'

type Frame = { header: Buffer; pixels: Uint8Array }
type Job = Frame & { resolve: (result: Buffer | null) => void }
type Filter = 'contrast' | 'relic' | 'riven' | 'adaptive'

const MAX_PIXELS = 4_194_304
const MAX_RESPONSE_BYTES = MAX_PIXELS + 64
const REQUEST_TIMEOUT_MS = 5000

class NativeOcr {
  private readonly process: ChildProcessWithoutNullStreams
  private readonly queue: Job[] = []
  private active?: Job
  private size?: number
  private timer?: NodeJS.Timeout
  private stopped = false

  constructor(executable: string) {
    this.process = spawn(executable, [], { windowsHide: true, stdio: 'pipe' })
    this.process.stderr.resume()
    this.process.stdout.on('readable', () => this.read())
    this.process.stdout.on('error', (error) => this.fail(error.message))
    this.process.stdin.on('error', (error) => this.fail(error.message))
    this.process.on('error', (error) => this.fail(error.message))
    this.process.on('close', (code, signal) => this.fail(`process exited (${code ?? signal})`))
  }

  prepare(frame: Frame): Promise<Buffer | null> {
    if (this.stopped) return Promise.resolve(null)
    return new Promise((resolve) => {
      this.queue.push({ ...frame, resolve })
      this.advance()
    })
  }

  private advance() {
    if (this.active || this.stopped) return
    this.active = this.queue.shift()
    if (!this.active) return
    this.timer = setTimeout(() => this.fail('request timed out'), REQUEST_TIMEOUT_MS)
    this.process.stdin.cork()
    this.process.stdin.write(this.active.header)
    this.process.stdin.write(this.active.pixels)
    this.process.stdin.uncork()
  }

  private read() {
    if (!this.active) return
    if (this.size === undefined) {
      const header: Buffer | null = this.process.stdout.read(4)
      if (!header) return
      this.size = header.readUInt32LE()
      if (this.size > MAX_RESPONSE_BYTES) {
        this.fail('invalid response size')
        return
      }
    }
    const result: Buffer | null = this.size ? this.process.stdout.read(this.size) : null
    if (this.size && !result) return
    if (result && (result[0] !== 0x50 || result[1] !== 0x35)) {
      this.fail('invalid grayscale image')
      return
    }
    clearTimeout(this.timer)
    this.size = undefined
    const active = this.active
    this.active = undefined
    active.resolve(result)
    this.advance()
  }

  private fail(reason: string) {
    if (!this.stopped) console.warn(`[Everything Warframe] Rust OCR image worker unavailable: ${reason}`)
    this.close()
  }

  close() {
    if (this.stopped) return
    this.stopped = true
    clearTimeout(this.timer)
    this.process.kill()
    this.active?.resolve(null)
    this.active = undefined
    for (const job of this.queue.splice(0)) job.resolve(null)
  }
}

let worker: NativeOcr | null | undefined

function nativeWorker() {
  if (worker !== undefined) return worker
  const executable = `everything-warframe-ocr${process.platform === 'win32' ? '.exe' : ''}`
  const dir = app.isPackaged ? process.resourcesPath : path.join(app.getAppPath(), 'dist-native')
  const location = path.join(dir, executable)
  worker = existsSync(location) ? new NativeOcr(location) : null
  return worker
}

export async function prepareNativeOcr(
  source: OcrPixels, filter: Filter, targetWidth: number, theme?: WfThemeId | null,
): Promise<Buffer | null> {
  if (process.env.EW_OCR_BACKEND === 'legacy') return null
  const { data, width, height, channelOrder } = source
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < 2 || height < 2 ||
      width * height > MAX_PIXELS || data.length !== width * height * 4 ||
      !Number.isFinite(targetWidth)) return null
  const instance = nativeWorker()
  if (!instance) return null

  const header = Buffer.alloc(25)
  header.write('EWO1', 'ascii')
  header.writeUInt32LE(width, 4)
  header.writeUInt32LE(height, 8)
  header.writeUInt32LE(Math.max(64, Math.min(1800, Math.round(targetWidth))), 12)
  header[17] = channelOrder === 'bgra' ? 1 : 0
  if (filter === 'riven') header[16] = 1
  if (filter === 'adaptive') header[16] = 6
  if (filter === 'relic' && theme) {
    const mask = relicThemeMask(theme)
    header[16] = mask.kind
    if (mask.kind === 2) {
      header[18] = mask.tolerance
      header.set(mask.colors.primary, 19)
      header.set(mask.colors.secondary, 22)
    }
  }
  return instance.prepare({ header, pixels: data })
}

export function closeNativeOcr() {
  worker?.close()
  worker = null
}
