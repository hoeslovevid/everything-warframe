import { execFileSync, spawn } from 'node:child_process'
import { existsSync, mkdtempSync, readdirSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { build } from 'esbuild'

function findLoader() {
  if (process.env.WEBVIEW2_LOADER_DLL) return path.resolve(process.env.WEBVIEW2_LOADER_DLL)

  const candidates = []
  const home = process.env.USERPROFILE
  if (home) {
    const packageDir = path.join(home, '.nuget', 'packages', 'microsoft.web.webview2')
    if (existsSync(packageDir)) {
      const versions = readdirSync(packageDir).sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))
      candidates.push(...versions.map((version) =>
        path.join(packageDir, version, 'runtimes', 'win-x64', 'native', 'WebView2Loader.dll')))
    }
  }
  const programFiles = process.env['ProgramFiles(x86)']
  if (programFiles) {
    const vswhere = path.join(programFiles, 'Microsoft Visual Studio', 'Installer', 'vswhere.exe')
    if (existsSync(vswhere)) {
      const installations = execFileSync(vswhere, ['-all', '-property', 'installationPath'], { encoding: 'utf8' })
        .trim().split(/\r?\n/).filter(Boolean)
      for (const install of installations) {
        const ide = path.join(install, 'Common7', 'IDE')
        candidates.push(
          path.join(ide, 'CommonExtensions', 'Microsoft', 'Markdown', 'runtimes', 'win-x64', 'native', 'WebView2Loader.dll'),
          path.join(ide, 'PrivateAssemblies', 'WebView2Loader.dll'),
        )
      }
    }
  }
  return candidates.find((file) => existsSync(file))
}

if (process.platform !== 'win32') throw new Error('The Rust desktop preview currently requires Windows.')
const smoke = process.argv.includes('--smoke')
const loader = findLoader()
if (!loader || !existsSync(loader)) {
  throw new Error('Set WEBVIEW2_LOADER_DLL to the x64 WebView2Loader.dll from the Microsoft.Web.WebView2 SDK.')
}
const ui = path.resolve('dist-native', 'desktop-ui')
const crate = path.resolve('native', 'desktop')
const target = 'x86_64-pc-windows-msvc'
const profile = smoke ? mkdtempSync(path.join(os.tmpdir(), 'ew-desktop-smoke-'))
  : path.join(process.env.LOCALAPPDATA || os.homedir(), 'Everything Warframe Rust Preview')

execFileSync(process.execPath, ['node_modules/vite/bin/vite.js', 'build', '--outDir', ui], { stdio: 'inherit' })
const defaults = await build({
  stdin: {
    contents: "export { DEFAULT_SETTINGS as settings } from './shared/types'",
    resolveDir: process.cwd(),
    loader: 'ts',
  },
  bundle: true, format: 'esm', platform: 'node', write: false,
})
const { settings } = await import('data:text/javascript;base64,' + Buffer.from(defaults.outputFiles[0].contents).toString('base64'))
settings.overlayVisible = false
settings.layoutEditMode = false
writeFileSync(path.join(ui, 'desktop-settings.json'), JSON.stringify(settings))

execFileSync('cargo', ['build', '--release', '--locked', '--target', target,
  '--manifest-path', path.join(crate, 'Cargo.toml'), '--target-dir', path.join(crate, 'target')], { stdio: 'inherit' })

const executable = path.join(crate, 'target', target, 'release', 'everything-warframe-desktop.exe')
const child = spawn(executable, [ui, loader, profile, ...(smoke ? ['--smoke'] : [])], {
  stdio: 'inherit', windowsHide: true,
})
child.on('error', (error) => { console.error(error.message); process.exitCode = 1 })
child.on('exit', (code) => { process.exitCode = code ?? 1 })
