{
  description = "Brood voor Weldadigheid bakery platform";

  nixConfig = {
    extra-substituters = [ "https://rbvermaa.cachix.org" ];
    extra-trusted-public-keys = [
      "rbvermaa.cachix.org-1:pNfK77adCg94nKplW/niSN7kgLqLmiEopPiarYNGBUw="
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    advisory-db = {
      url = "github:rustsec/advisory-db";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      rust-overlay,
      advisory-db,
    }:
    let
      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f (mkContext system));

      mkContext =
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ (import rust-overlay) ];
          };
          toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
          inherit (pkgs) lib;
          craneLib = (crane.mkLib pkgs).overrideToolchain (_: toolchain);
          htmx = pkgs.callPackage ./nix/htmx.nix { };
          axe = pkgs.callPackage ./nix/axe-core.nix { };
          fonts = pkgs.callPackage ./nix/fonts.nix { };
          lucide = pkgs.callPackage ./nix/lucide.nix { };
          assetEnv = {
            HTMX_JS = "${htmx}";
            FONTS_DIR = "${fonts}";
            LUCIDE_DIR = "${lucide}";
          };
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              (craneLib.fileset.commonCargoSources ./.)
              ./crates/db/migrations
              ./.sqlx
              ./.cargo/audit.toml
              (lib.fileset.fileFilter (file: file.hasExt "ftl") ./locales)
              (lib.fileset.fileFilter (file: file.hasExt "snap") ./crates)
              (lib.fileset.fileFilter (file: file.hasExt "proptest-regressions") ./crates)
              ./design
              ./templates
              ./typst
              ./docs/permissions.md
              ./apps/server/tests/snapshots
              ./e2e/testdata
              ./crates/notify/tests/snapshots
            ];
          };
          commonArgs = {
            inherit src;
            pname = "bakflow";
            version = "0.1.0";
            strictDeps = true;
            # Query macros read .sqlx/, never a live database (make sqlx-prepare).
            SQLX_OFFLINE = "true";
          }
          // assetEnv;
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          postgresql = pkgs.postgresql_17;
          postgres = import ./nix/postgres.nix { inherit postgresql; };
          cli = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              pname = "cli";
              cargoExtraArgs = "--locked --package cli";
              doCheck = false;
              meta.mainProgram = "cli";
            }
          );
          e2e = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              pname = "e2e";
              cargoExtraArgs = "--locked --package e2e";
              doCheck = false;
              meta.mainProgram = "e2e";
            }
          );
        in
        {
          inherit
            pkgs
            toolchain
            craneLib
            src
            commonArgs
            cargoArtifacts
            postgresql
            postgres
            assetEnv
            cli
            e2e
            axe
            ;
        };

      # KVM runners are x86_64-linux (ADR 0033).
      e2eVm =
        {
          pkgs,
          postgresql,
          cli,
          e2e,
          axe,
          ...
        }:
        pkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") (
          import ./nix/e2e-vm.nix {
            inherit
              nixpkgs
              pkgs
              cli
              e2e
              axe
              postgresql
              ;
            inherit (self.packages.${pkgs.stdenv.hostPlatform.system}) server;
          }
        );

      images =
        { pkgs, postgresql, ... }:
        pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux (
          import ./nix/images.nix {
            inherit pkgs postgresql;
            inherit (self.packages.${pkgs.stdenv.hostPlatform.system}) server cli;
          }
        );
    in
    {
      checks = forAllSystems (
        {
          pkgs,
          craneLib,
          src,
          commonArgs,
          cargoArtifacts,
          postgres,
          cli,
          ...
        }@ctx:
        (images ctx).checks or { }
        // pkgs.lib.optionalAttrs (e2eVm ctx ? check) { e2e = (e2eVm ctx).check; }
        // {
          fmt = craneLib.cargoFmt { inherit (commonArgs) src pname version; };

          image-load = import ./nix/image-load-check.nix { inherit pkgs; };

          clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--workspace --all-targets --all-features -- --deny warnings";
            }
          );

          nextest = craneLib.cargoNextest (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoNextestExtraArgs = "--workspace --all-features --no-tests=pass";
              doInstallCargoArtifacts = false;
              TZDIR = "${pkgs.tzdata}/share/zoneinfo";
              nativeBuildInputs = postgres.packages ++ [ pkgs.rustic ];
              preCheck = postgres.start;
              postCheck = postgres.stop;
              # The tests bind 127.0.0.1; the macOS sandbox blocks that without this.
              __darwinAllowLocalNetworking = true;
            }
          );

          deny = craneLib.cargoDeny {
            inherit (commonArgs) pname version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                (craneLib.fileset.commonCargoSources ./.)
                ./deny.toml
              ];
            };
          };

          audit = craneLib.cargoAudit {
            inherit (commonArgs) src pname version;
            inherit advisory-db;
          };

          layers = craneLib.mkCargoDerivation (
            commonArgs
            // {
              inherit cargoArtifacts;
              pnameSuffix = "-layers";
              buildPhaseCargoCommand = "cargo xtask layers";
              installPhaseCommand = "mkdir -p $out";
              doInstallCargoArtifacts = false;
            }
          );

          unsafe-forbid = craneLib.mkCargoDerivation (
            commonArgs
            // {
              inherit cargoArtifacts;
              pnameSuffix = "-unsafe-forbid";
              buildPhaseCargoCommand = "cargo xtask unsafe-forbid";
              installPhaseCommand = "mkdir -p $out";
              doInstallCargoArtifacts = false;
            }
          );

          adr-numbers = craneLib.mkCargoDerivation (
            commonArgs
            // {
              inherit cargoArtifacts;
              src = pkgs.lib.fileset.toSource {
                root = ./.;
                fileset = pkgs.lib.fileset.unions [
                  (craneLib.fileset.commonCargoSources ./.)
                  ./docs/decisions
                ];
              };
              pnameSuffix = "-adr-numbers";
              buildPhaseCargoCommand = "cargo xtask adr-numbers";
              installPhaseCommand = "mkdir -p $out";
              doInstallCargoArtifacts = false;
            }
          );

          coverage-report = craneLib.cargoLlvmCov (
            commonArgs
            // {
              inherit cargoArtifacts;
              # One process per test, as in the nextest check. Under `cargo test` every
              # #[sqlx::test] in a binary shares one 20-connection master pool, and tests
              # that hold a connection while the app waits for another deadlock until the
              # 30 s acquire timeout.
              cargoLlvmCovCommand = "nextest";
              NEXTEST_SHOW_PROGRESS = "counter";
              # Not e2e (ADR 0033): its binaries add copies of the async fn wrappers of the
              # crates it calls, which moves which of their lines llvm-cov reports as run.
              cargoLlvmCovExtraArgs = "--workspace --exclude e2e --all-features --no-tests=pass --remap-path-prefix --lcov --output-path $out";
              TZDIR = "${pkgs.tzdata}/share/zoneinfo";
              nativeBuildInputs = postgres.packages ++ [
                pkgs.rustic
                pkgs.cargo-nextest
              ];
              preBuild = postgres.start;
              postBuild = postgres.stop;
              __darwinAllowLocalNetworking = true;
            }
          );

          sqlx-prepare = craneLib.mkCargoDerivation (
            commonArgs
            // {
              inherit cargoArtifacts;
              pnameSuffix = "-sqlx-prepare";
              SQLX_OFFLINE = "false";
              nativeBuildInputs = postgres.packages ++ [ pkgs.sqlx-cli ];
              preBuild = postgres.start;
              buildPhaseCargoCommand = ''
                # apalis-postgres checks its queries online too when SQLX_OFFLINE is false (ADR 0011).
                apalis="$(cargo metadata --format-version 1 --locked \
                  | grep -o "\"manifest_path\":\"[^\"]*apalis-postgres-[^/\"]*/Cargo.toml\"" \
                  | sed -e "s/\"manifest_path\":\"//" -e "s|/Cargo.toml\"$||")"
                sqlx migrate run --source "$apalis/migrations"
                sqlx migrate run --ignore-missing --source crates/db/migrations
                cargo sqlx prepare --workspace --check -- --all-targets --all-features
              '';
              postBuild = postgres.stop;
              installPhaseCommand = "mkdir -p $out";
              doInstallCargoArtifacts = false;
            }
          );

          restore = import ./nix/restore-check.nix { inherit pkgs cli postgres; };

          coverage = craneLib.mkCargoDerivation (
            commonArgs
            // {
              inherit cargoArtifacts;
              pnameSuffix = "-coverage";
              coverageReport = self.checks.${pkgs.stdenv.hostPlatform.system}.coverage-report;
              buildPhaseCargoCommand = "cargo xtask coverage $coverageReport";
              installPhaseCommand = "mkdir -p $out";
              doInstallCargoArtifacts = false;
            }
          );
        }
      );

      packages = forAllSystems (
        {
          pkgs,
          toolchain,
          craneLib,
          commonArgs,
          cargoArtifacts,
          cli,
          ...
        }@ctx:
        (images ctx).packages or { }
        // pkgs.lib.optionalAttrs (e2eVm ctx ? toplevel) { e2e-vm-system = (e2eVm ctx).toplevel; }
        // rec {
          server = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              pname = "server";
              cargoExtraArgs = "--locked --package server --features ai";
              doCheck = false;
              meta.mainProgram = "server";
            }
          );
          inherit cli;
          ci-deps = pkgs.linkFarmFromDrvs "ci-deps" [
            cargoArtifacts
            toolchain
          ];
          default = server;
        }
      );

      devShells = forAllSystems (
        {
          pkgs,
          craneLib,
          assetEnv,
          axe,
          ...
        }:
        {
          default = craneLib.devShell (
            assetEnv
            // {
              AXE_JS = "${axe}/axe.min.js";
              # Only the cargo checks: the image, restore and e2e checks would build the
              # workspace, so a stale .sqlx/ would keep the shell from starting.
              checks = removeAttrs self.checks.${pkgs.stdenv.hostPlatform.system} [
                "restore"
                "image-contents"
                "e2e"
              ];
              SQLX_OFFLINE = "true";
              packages = with pkgs; [
                gnumake
                postgresql_17
                sqlx-cli
                cargo-nextest
                cargo-insta
                cargo-llvm-cov
                cargo-deny
                cargo-audit
                rustic
                curl
                sops
                age
                typst
              ];
            }
          );
        }
      );

      formatter = forAllSystems ({ pkgs, ... }: pkgs.nixfmt-rfc-style);
    };
}
