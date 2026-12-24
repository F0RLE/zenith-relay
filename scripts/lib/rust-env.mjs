import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, statSync } from "node:fs";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export function repoRoot() {
  return resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
}

function versionParts(versionText) {
  return versionText.split(".").map((part) => Number.parseInt(part, 10) || 0);
}

function compareVersions(leftVersion, rightVersion) {
  const leftParts = versionParts(leftVersion);
  const rightParts = versionParts(rightVersion);
  for (let index = 0; index < Math.max(leftParts.length, rightParts.length); index += 1) {
    const versionDifference = (leftParts[index] ?? 0) - (rightParts[index] ?? 0);
    if (versionDifference !== 0) return versionDifference;
  }
  return 0;
}

function versionDirectories(root) {
  if (!root || !existsSync(root)) return [];
  return readdirSync(root, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && /^\d+(?:\.\d+)+$/.test(entry.name))
    .map((entry) => entry.name)
    .sort(compareVersions)
    .reverse();
}

function existingPathEntries(entries) {
  return entries.filter((entry) => entry && existsSync(entry));
}

export function toolOnPath(env, executable) {
  for (const entry of (env.Path ?? env.PATH ?? "").split(delimiter)) {
    const directory = entry.trim().replace(/^"(.*)"$/, "$1");
    if (!isAbsolute(directory)) continue;
    const candidate = join(directory, executable);
    try {
      if (statSync(candidate, { throwIfNoEntry: false })?.isFile()) return candidate;
    } catch {
      // An inaccessible PATH entry should not mask usable tools later in PATH.
    }
  }
  return "";
}

export function prependPath(env, entries) {
  const pathKey = process.platform === "win32" ? "Path" : "PATH";
  const existingPathValue = env[pathKey] ?? env.PATH ?? "";
  const pathEntries = [
    ...existingPathEntries(entries),
    ...existingPathValue.split(delimiter).filter(Boolean),
  ];
  const seen = new Set();
  const uniqueEntries = pathEntries.filter((entry) => {
    const normalizedEntry = process.platform === "win32" ? entry.toLowerCase() : entry;
    if (seen.has(normalizedEntry)) return false;
    seen.add(normalizedEntry);
    return true;
  });
  env[pathKey] = uniqueEntries.join(delimiter);
  env.PATH = env[pathKey];
}

function locateMsvcTools(root) {
  const versionsRoot = join(root, "VC", "Tools", "MSVC");
  for (const version of versionDirectories(versionsRoot)) {
    const install = join(versionsRoot, version);
    const bin = join(install, "bin", "Hostx64", "x64");
    if (
      existsSync(join(bin, "cl.exe")) &&
      existsSync(join(bin, "link.exe")) &&
      existsSync(join(install, "include")) &&
      existsSync(join(install, "lib", "x64"))
    ) {
      return { root, version, install, bin };
    }
  }
  return null;
}

function locateWindowsSdk(sdkRoots) {
  for (const sdkRoot of sdkRoots.filter(Boolean)) {
    const includeRoot = join(sdkRoot, "Include");
    const libRoot = join(sdkRoot, "Lib");
    const binRoot = join(sdkRoot, "bin");
    for (const version of versionDirectories(includeRoot)) {
      const include = join(includeRoot, version);
      const lib = join(libRoot, version);
      const bin = join(binRoot, version, "x64");
      if (
        existsSync(join(include, "ucrt")) &&
        existsSync(join(include, "um")) &&
        existsSync(join(include, "shared")) &&
        existsSync(join(lib, "ucrt", "x64")) &&
        existsSync(join(lib, "um", "x64")) &&
        existsSync(join(bin, "rc.exe"))
      ) {
        return { root: sdkRoot, version, include, lib, bin };
      }
    }
  }
  return null;
}

function configureMsvcEnvironment(env, tools, sdk) {
  const includeEntries = [
    join(tools.install, "include"),
    join(tools.root, "VC", "Auxiliary", "VS", "include"),
    join(sdk.include, "ucrt"),
    join(sdk.include, "um"),
    join(sdk.include, "shared"),
    join(sdk.include, "winrt"),
    join(sdk.include, "cppwinrt"),
  ];
  const libEntries = [
    join(tools.install, "lib", "x64"),
    join(sdk.lib, "ucrt", "x64"),
    join(sdk.lib, "um", "x64"),
  ];

  env.VCINSTALLDIR = `${join(tools.root, "VC")}${process.platform === "win32" ? "\\" : ""}`;
  env.VCToolsInstallDir = `${tools.install}${process.platform === "win32" ? "\\" : ""}`;
  env.VCToolsVersion = tools.version;
  env.VSCMD_ARG_TGT_ARCH = "x64";
  env.WindowsSdkDir = `${sdk.root}${process.platform === "win32" ? "\\" : ""}`;
  env.WindowsSDKVersion = `${sdk.version}${process.platform === "win32" ? "\\" : ""}`;
  env.INCLUDE = existingPathEntries(includeEntries).join(";");
  env.LIB = existingPathEntries(libEntries).join(";");

  prependPath(env, [
    tools.bin,
    sdk.bin,
    join(tools.root, "MSBuild", "Current", "Bin", "amd64"),
  ]);
}

function configurePortableWindowsToolchain(env, developmentHome) {
  const configuredRoot = env.ZENITH_MSVC_ROOT;
  const portableRoot = configuredRoot || join(developmentHome, "visual-studio", "build-tools");
  const tools = locateMsvcTools(portableRoot);
  if (!tools) return false;

  const sdkRoots = [
    env.ZENITH_WINDOWS_SDK_ROOT,
    join(portableRoot, "Windows Kits", "10"),
    join(developmentHome, "windows-sdk"),
  ];
  const sdk = locateWindowsSdk(sdkRoots);
  if (!sdk) {
    throw new Error(
      `Portable MSVC was found at ${portableRoot}, but no Windows SDK was found. ` +
      "Install the SDK under Development/windows-sdk or set ZENITH_WINDOWS_SDK_ROOT.",
    );
  }

  configureMsvcEnvironment(env, tools, sdk);
  return true;
}

// Match the workspace's PowerShell setup. bindgen needs the library, not
// another compiler ahead of MSVC on PATH.
export function configurePortableLibclang(env, developmentHome) {
  if (env.LIBCLANG_PATH || !isAbsolute(developmentHome)) return;
  const bin = join(developmentHome, "tools", "llvm", "bin");
  if (statSync(join(bin, "libclang.dll"), { throwIfNoEntry: false })?.isFile()) {
    env.LIBCLANG_PATH = bin;
  }
}

function installedVswhere() {
  const registry = spawnSync("reg.exe", [
    "query", "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion",
    "/v", "ProgramFilesDir (x86)", "/reg:64",
  ], { encoding: "utf8", windowsHide: true });
  const directory = registry.status === 0
    ? /^\s+ProgramFilesDir \(x86\)\s+REG_SZ\s+([A-Z]:\\[^\r\n]+)$/im.exec(registry.stdout)?.[1]?.trimEnd()
    : undefined;
  return directory ? join(directory, "Microsoft Visual Studio", "Installer", "vswhere.exe") : "";
}

export function withZenithRustEnv(env = process.env, { inspect = false } = {}) {
  const nextEnvironment = { ...env };
  const nodeBin = dirname(process.execPath);
  const pathKey = process.platform === "win32" ? "Path" : "PATH";
  prependPath(nextEnvironment, [nodeBin]);

  if (process.platform === "win32") {
    const probe = inspect ? {} : spawnSync("rustc.exe", ["--print", "sysroot"], {
      // rustup resolves rust-toolchain.toml from cwd, not from this module.
      cwd: repoRoot(),
      env: nextEnvironment,
      encoding: "utf8",
      windowsHide: true,
    });
    const sysroot = probe.status === 0 ? probe.stdout.trim() : "";
    const toolchainBin = join(sysroot, "bin");
    if (sysroot && existsSync(join(toolchainBin, "cargo.exe"))) {
      const rustupHome = dirname(dirname(sysroot));
      const cargoHome = join(dirname(rustupHome), "cargo-home");
      if (existsSync(join(cargoHome, "bin", "cargo.exe"))) {
        nextEnvironment.CARGO_HOME = cargoHome;
        nextEnvironment.RUSTUP_HOME = rustupHome;
      }
      prependPath(nextEnvironment, [toolchainBin]);
    }

    const developmentHome = nextEnvironment.DEVELOPMENT_HOME
      || (nextEnvironment.USERPROFILE ? join(nextEnvironment.USERPROFILE, "Development") : "");
    configurePortableLibclang(nextEnvironment, developmentHome);
    const portableToolchainConfigured = configurePortableWindowsToolchain(
      nextEnvironment,
      developmentHome,
    );

    const vswhere = portableToolchainConfigured ? "" : installedVswhere();
    if (vswhere && existsSync(vswhere)) {
      const located = spawnSync(
        vswhere,
        [
          "-latest",
          "-products",
          "*",
          "-requires",
          "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
          "-property",
          "installationPath",
        ],
        { encoding: "utf8", windowsHide: true },
      );
      const install = located.status === 0 ? located.stdout.trim() : "";
      const vcvars = join(install, "VC", "Auxiliary", "Build", "vcvars64.bat");
      if (install && existsSync(vcvars)) {
        const initialized = spawnSync(
          "cmd.exe", ["/d", "/v:off", "/c", "chcp 65001 >nul && call .\\vcvars64.bat >nul && set"],
          {
            cwd: dirname(vcvars),
            env: nextEnvironment,
            encoding: "utf8",
            windowsVerbatimArguments: true,
            windowsHide: true,
          },
        );
        if (initialized.status === 0) {
          for (const line of initialized.stdout.split(/\r?\n/)) {
            const separator = line.indexOf("=");
            if (separator > 0) {
              nextEnvironment[line.slice(0, separator)] = line.slice(separator + 1);
            }
          }
          nextEnvironment.PATH = nextEnvironment[pathKey];
        }
      }
    }

    const visualStudioRoot = nextEnvironment.VSINSTALLDIR
      || (nextEnvironment.VCINSTALLDIR ? dirname(nextEnvironment.VCINSTALLDIR) : "")
      || (developmentHome ? join(developmentHome, "visual-studio", "build-tools") : "");
    const cmakeRoot = visualStudioRoot
      ? join(
          visualStudioRoot,
          "Common7",
          "IDE",
          "CommonExtensions",
          "Microsoft",
          "CMake",
        )
      : "";
    const cmakeExecutable = toolOnPath(nextEnvironment, "cmake.exe")
      || join(cmakeRoot, "CMake", "bin", "cmake.exe");
    const ninjaExecutable = toolOnPath(nextEnvironment, "ninja.exe")
      || join(cmakeRoot, "Ninja", "ninja.exe");
    const toolPaths = [
      existsSync(cmakeExecutable) ? dirname(cmakeExecutable) : "",
      existsSync(ninjaExecutable) ? dirname(ninjaExecutable) : "",
      existsSync(join(visualStudioRoot, "MSBuild", "Current", "Bin", "amd64", "MSBuild.exe"))
        ? join(visualStudioRoot, "MSBuild", "Current", "Bin", "amd64")
        : "",
    ].filter(Boolean);

    if (developmentHome) {
      const nasmHome = join(developmentHome, "tools", "nasm-3.02");
      if (existsSync(join(nasmHome, "nasm.exe"))) {
        toolPaths.unshift(nasmHome);
      }
    }

    if (toolPaths.length > 0) {
      prependPath(nextEnvironment, toolPaths);
    }

    // Ninja uses the configured portable MSVC/SDK paths directly; Visual Studio
    // generators require an SDK registered with the system.
    if (portableToolchainConfigured && existsSync(ninjaExecutable)) {
      configureNinjaEnvironment(nextEnvironment, ninjaExecutable);
    }

    // Keep MSBuild's temporary archive files with local build diagnostics.
    const buildTemp = join(repoRoot(), ".build", "rust", "msbuild-temp");
    if (!inspect) {
      mkdirSync(buildTemp, { recursive: true });
      nextEnvironment.TEMP = buildTemp;
      nextEnvironment.TMP = buildTemp;
    }
    nextEnvironment.AWS_LC_SYS_CMAKE_BUILDER ??= "1";
  }

  return nextEnvironment;
}

export function configureNinjaEnvironment(env, executable) {
  env.CMAKE_GENERATOR = "Ninja";
  env.CMAKE_MAKE_PROGRAM = executable;
  // These belong to Visual Studio generators and make Ninja configuration fail.
  delete env.CMAKE_GENERATOR_PLATFORM;
  delete env.CMAKE_GENERATOR_TOOLSET;
  delete env.CMAKE_GENERATOR_INSTANCE;
}
