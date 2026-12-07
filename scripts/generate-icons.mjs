import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const source = join(root, 'web/public/brand/seeagents-launcher.svg');
const stage = mkdtempSync(join(tmpdir(), 'seeagents-icons-'));
const tauri = join(root, 'node_modules/@tauri-apps/cli/tauri.js');
function render(...options) {
  execFileSync(process.execPath, [tauri, 'icon', source, '--output', stage, ...options]);
}
function publish(name, destination) {
  copyFileSync(join(stage, name), join(root, destination));
}

try {
  render('--ios-color', '#262624');
  for (const file of readdirSync(stage, { withFileTypes: true })) {
    if (file.isFile()) publish(file.name, 'src-tauri/icons/' + file.name);
  }
  for (const density of ['xxhdpi', 'xxxhdpi']) {
    const launcher = 'mipmap-' + density + '/ic_launcher.png';
    publish('android/' + launcher, 'android/app/src/main/res/' + launcher);
  }
  // The flattened App Store icon uses an opaque canvas and RGB PNG encoding.
  const iosIcon = join(root, 'ios/SeeAgents/Assets.xcassets/AppIcon.appiconset/icon-1024.png');
  if (process.platform === 'darwin') {
    execFileSync('xcrun', ['swift', join(root, 'scripts/opaque-app-icon.swift'), join(stage, 'ios/AppIcon-512@2x.png'), iosIcon]);
  } else {
    console.warn('Run on macOS to update the iOS App Store icon.');
  }

  render('--png', '180', '--png', '192', '--png', '512');
  publish('180x180.png', 'web/public/icons/apple-touch-icon.png');
  for (const size of [192, 512]) {
    publish(size + 'x' + size + '.png', 'web/public/icons/icon-' + size + '.png');
  }
  copyFileSync(source, join(root, 'web/public/favicon.svg'));
} finally {
  rmSync(stage, { recursive: true, force: true });
}
