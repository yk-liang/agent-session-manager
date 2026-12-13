import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const TARGETS = [
  { triple: 'x86_64-unknown-linux-musl', resource: 'asm-remote-linux-x86_64' },
  { triple: 'aarch64-unknown-linux-musl', resource: 'asm-remote-linux-aarch64' },
];
const root = fileURLToPath(new URL('..', import.meta.url));
const manifestDir = path.join(root, 'src-tauri');
const targetDir = process.env.CARGO_TARGET_DIR
  ? path.resolve(manifestDir, process.env.CARGO_TARGET_DIR)
  : path.join(manifestDir, 'target');
const stageDir = path.join(manifestDir, 'resources', 'remote');

const requested = process.argv.slice(2);
const targets = requested.length
  ? requested.map(triple => {
      const match = TARGETS.find(entry => entry.triple === triple);
      if (!match) {
        console.error(`Unsupported remote target: ${triple}`);
        process.exit(2);
      }
      return match;
    })
  : TARGETS;

const cargoBin = path.join(homedir(), '.cargo', 'bin');
const cargo = existsSync(path.join(cargoBin, 'cargo')) ? path.join(cargoBin, 'cargo') : 'cargo';
// 远端助手按体积优化，不影响桌面应用自身的 release 配置。
const env = {
  ...process.env,
  PATH: `${cargoBin}${path.delimiter}${process.env.PATH ?? ''}`,
  CARGO_PROFILE_RELEASE_OPT_LEVEL: 's',
  CARGO_PROFILE_RELEASE_LTO: 'true',
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '1',
  CARGO_PROFILE_RELEASE_STRIP: 'symbols',
};

mkdirSync(stageDir, { recursive: true });

for (const { triple, resource } of targets) {
  console.log(`Building asm-remote for ${triple}...`);
  const result = spawnSync(
    cargo,
    ['zigbuild', '--release', '--locked', '-p', 'asm-core', '--bin', 'asm-remote', '--target', triple],
    { cwd: manifestDir, env, stdio: 'inherit' },
  );
  if (result.error) {
    console.error(`Failed to launch cargo zigbuild: ${result.error.message}`);
    process.exit(1);
  }
  if (result.status !== 0) {
    process.exit(result.status ?? 1);
  }
  const staged = path.join(stageDir, resource);
  copyFileSync(path.join(targetDir, triple, 'release', 'asm-remote'), staged);
  chmodSync(staged, 0o755);
}
