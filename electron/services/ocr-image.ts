import { createRequire } from 'node:module'
import { filterRelicPixels, filterRivenPixels, type WfThemeId } from './wfinfo-theme'
import { findRelicTextBand } from '../../shared/ocr-quality'
import { prepareNativeOcr } from './native-ocr'

export type OcrPixels = { data: Uint8Array; width: number; height: number; channelOrder?: 'rgba' | 'bgra' }
type Preparation = { mode: 'relic' | 'riven'; filtered: boolean; theme?: WfThemeId | null; targetWidth: number }
export type PreparedOcr = { image: Buffer; backend: 'rust' | 'legacy' }
const nodeRequire = createRequire(__filename)

/** Used by the live scanner and offline replay. */
export async function prepareOcrPixels(source: OcrPixels, opts: Preparation): Promise<PreparedOcr> {
  const useMask = opts.filtered && (opts.mode === 'riven' || Boolean(opts.theme))
  if (opts.mode === 'riven') {
    const { width, height } = source
    const pgm = useMask ? await prepareNativeOcr(source, 'riven', opts.targetWidth) : null
    if (pgm) {
      const header = Buffer.from('P5\n' + width + ' ' + height + '\n255\n')
      if (pgm.length === header.length + width * height && pgm.subarray(0, header.length).equals(header)) {
        const image = await renderWithSharp(pgm.subarray(header.length), 1, width, height, opts, true)
        return { image, backend: 'rust' }
      }
    }
  } else {
    const image = await prepareNativeOcr(source, useMask ? 'relic' : 'contrast', opts.targetWidth, opts.theme)
    if (image) return { image, backend: 'rust' }
  }
  return { image: await prepareLegacyOcrPixels(source, opts), backend: 'legacy' }
}

async function prepareLegacyOcrPixels(source: OcrPixels, opts: Preparation): Promise<Buffer> {
  let data: Buffer = Buffer.from(source.data)
  const { width, height } = source
  const useMask = opts.filtered && (opts.mode === 'riven' || Boolean(opts.theme))
  const bgra = source.channelOrder === 'bgra'
  if (useMask !== bgra) {
    for (let i = 0; i < data.length; i += 4) [data[i], data[i + 2]] = [data[i + 2], data[i]]
  }
  if (useMask) {
    data = opts.mode === 'riven' ? filterRivenPixels(data, width, height)
      : filterRelicPixels(data, width, height, opts.theme!)
  }
  return renderWithSharp(data, 4, width, height, opts, useMask)
}

async function renderWithSharp(data: Buffer, channels: 1 | 4, width: number, height: number, opts: Preparation, useMask: boolean) {
  const sharp = nodeRequire('sharp') as typeof import('sharp')
  let image = sharp(data, { raw: { width, height, channels } })
  if (opts.mode === 'relic' && useMask) {
    const band = findRelicTextBand(data, width, height)
    if (band) image = image.extract({ left: 0, top: band.top, width, height: band.height })
  }
  image = image.grayscale().normalize()
  image = useMask ? image.sharpen({ sigma: .6 }) : image.negate().linear(1.3, -12)
  const rendered = await image.resize({ width: Math.max(64, Math.min(1800, opts.targetWidth)), kernel: 'lanczos3' })
    .raw().toBuffer({ resolveWithObject: true })
  // Materialize contrast before padding: sharp's fixed operation ordering would
  // otherwise invert the white border on the unfiltered fallback.
  return sharp(rendered.data, { raw: { width: rendered.info.width, height: rendered.info.height, channels: rendered.info.channels } })
    .extend({ top: 16, bottom: 16, left: 16, right: 16, background: '#ffffff' })
    .png().toBuffer()
}
