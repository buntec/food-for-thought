{
  lib,
  rustPlatform,
  buildNpmPackage,
  importNpmLock,
  nodejs_24,
  versionCheckHook,
  # The full commit, as the sandbox has no Git history.
  commit ? "",
}:

let
  inherit (lib) fileset;
  root = ../.;
  inherit ((lib.importTOML ../Cargo.toml).package) version;

  frontend = buildNpmPackage {
    pname = "fft-frontend";
    inherit version;
    src = fileset.toSource {
      root = ../frontend;
      fileset = fileset.unions [
        ../frontend/index.html
        ../frontend/package.json
        ../frontend/package-lock.json
        ../frontend/public
        ../frontend/src
        ../frontend/tsconfig.json
        ../frontend/vite.config.ts
      ];
    };
    nodejs = nodejs_24;
    # Takes the hashes from package-lock.json, so there is none to update here.
    npmDeps = importNpmLock { npmRoot = ../frontend; };
    inherit (importNpmLock) npmConfigHook;
    installPhase = ''
      runHook preInstall
      cp -r dist $out
      runHook postInstall
    '';
  };
in
rustPlatform.buildRustPackage {
  pname = "fft";
  inherit version;
  src = fileset.toSource {
    inherit root;
    fileset = fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../LICENSE
      ../build.rs
      ../frontend/public/icon-192.png
      ../migrations
      ../skills/fft
      ../src
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  env.FFT_COMMIT = commit;
  preBuild = ''
    # Nixpkgs asks for its own libraries. Use those of the locked crates, like the
    # release binaries. fft needs FTS5 in SQLite, for example.
    export AWS_LC_SYS_USE_SYSTEM=0 LIBSQLITE3_SYS_USE_PKG_CONFIG=0
    cp -r ${frontend} frontend/dist
  '';

  # CI runs the tests. Integration tests would also build fft again, with test features.
  doCheck = false;

  postInstall = ''
    install -Dm444 LICENSE -t $out/share/licenses/fft
  '';

  nativeInstallCheckInputs = [ versionCheckHook ];
  doInstallCheck = true;
  postInstallCheck = ''
    test "$($out/bin/fft --version)" = "fft ${version} (${if commit == "" then "unknown" else commit})"
  '';

  passthru = { inherit frontend; };

  meta = {
    description = "Modern and extensible self-hosted feed reader";
    homepage = "https://github.com/buntec/food-for-thought";
    changelog = "https://github.com/buntec/food-for-thought/blob/main/CHANGELOG.md";
    license = lib.licenses.mit;
    mainProgram = "fft";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}
