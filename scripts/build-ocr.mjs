import { execFileSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, readFileSync } from 'node:fs'
import path from 'node:path'

const crate = path.resolve('native/ocr')
const target = path.join(crate, 'target')
const output = path.resolve('dist-native')
const executable = `everything-warframe-ocr${process.platform === 'win32' ? '.exe' : ''}`

execFileSync('cargo', [
  'build', '--release', '--locked', '--manifest-path', path.join(crate, 'Cargo.toml'),
  '--target-dir', target,
], { stdio: 'inherit' })

mkdirSync(output, { recursive: true })
const built = path.join(target, 'release', executable)
const staged = path.join(output, executable)
if (!existsSync(staged) || !readFileSync(built).equals(readFileSync(staged))) {
  copyFileSync(built, staged)
}
