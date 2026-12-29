pipeline {
    agent none

    triggers {
        // Devel build at 3am UTC (matches GitHub Actions devel.yml)
        // Devel image rebuild at 4am UTC (matches docker.yml build-devel job schedule)
        cron('0 3 * * *\n0 4 * * *')
    }

    environment {
        PROJECT_NAME = "${env.GIT_URL.tokenize('/').last().replaceFirst(/\.git$/, '')}"
        PROJECT_ORG = "${env.GIT_URL.tokenize('/').dropRight(1).last()}"
        INTERNAL_NAME = "${env.GIT_URL.tokenize('/').last().replaceFirst(/\.git$/, '')}"
        // Configure the same shared absolute TMPDIR on every Jenkins agent; fallback is the agent HOME/.local/tmp.
        PROJECT_TMP_DIR = "${env.TMPDIR ?: env.HOME + '/.local/tmp'}/${PROJECT_ORG}/${INTERNAL_NAME}"
        BINDIR = "${PROJECT_TMP_DIR}/rust/bin"
        RELDIR = "${PROJECT_TMP_DIR}/rust/release"
        ARCHIVE_DIR = "binaries"
        // Jenkins Rust caches use the canonical project temporary directory shared by agents.
        CARGO_CACHE = "${PROJECT_TMP_DIR}/rust/cargo"
        SCCACHE_CACHE = "${PROJECT_TMP_DIR}/rust/sccache"
        CARGO_TARGET = "${PROJECT_TMP_DIR}/rust/target"

        // =========================================================================
        // GIT PROVIDER CONFIGURATION
        // Credential scope: GIT_CREDENTIALS_ID is only the credential ID, never the secret. The secret is bound with
        // withCredentials inside the stages that need it (registry login, release upload), which run only for branch 'main',
        // a tag or a release BUILD_TYPE. REQUIRED job setting: the multibranch source's "Discover pull requests from forks"
        // uses Trust: Nobody, so a fork pull request runs the TARGET branch's Jenkinsfile and its own code can never bind it
        // Uncomment ONE block below based on your git hosting platform
        // =========================================================================

        // ----- GITHUB (default) -----
        GIT_FQDN = 'github.com'
        // Jenkins credentials ID
        GIT_CREDENTIALS_ID = 'github-token'
        REGISTRY = "ghcr.io/${PROJECT_ORG}/${INTERNAL_NAME}".toLowerCase()
        DOCS_URL = "https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}/tree/main/docs"

        // ----- GITEA / FORGEJO (self-hosted) -----
        // GIT_FQDN = 'git.example.com'  // Your Gitea/Forgejo domain
        // GIT_CREDENTIALS_ID = 'gitea-token'  // Jenkins credentials ID
        // REGISTRY = "${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}".toLowerCase()
        // DOCS_URL = "https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}/src/branch/main/docs"

        // ----- GITLAB (gitlab.com or self-hosted) -----
        // GIT_FQDN = 'gitlab.com'  // or your self-hosted GitLab domain
        // GIT_CREDENTIALS_ID = 'gitlab-token'  // Jenkins credentials ID
        // REGISTRY = "registry.${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}".toLowerCase()
        // DOCS_URL = "https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}/-/tree/main/docs"

        // ----- DOCKER HUB OR ANOTHER THIRD-PARTY REGISTRY -----
        // Keep the provider block above; also set DOCKER_USERNAME here and add the DOCKER_TOKEN credential: the same tags are copied there

        // =========================================================================
    }

    stages {
        stage('Setup') {
            agent { label 'amd64' }
            steps {
                script {
                    // Determine build type and version
                    if ((env.TAG_NAME ?: '') ==~ /^(\d{14}|[vV]?\d+\.\d+\.\d+)-beta$/) {
                        // Beta build (a -beta tag: YYYYMMDDHHMMSS-beta or MAJOR.MINOR.PATCH-beta) - matches beta.yml
                        env.BUILD_TYPE = 'beta'
                        env.VERSION = env.TAG_NAME.replaceFirst('^[vV]', '')
                    } else if (env.TAG_NAME && !(env.TAG_NAME ==~ /^[vV]?\d+\.\d+\.\d+$/)) {
                        // Neither a stable tag nor a -beta tag: nothing is built or published
                        error("Tag '${env.TAG_NAME}' is not a release tag (MAJOR.MINOR.PATCH, optional leading v or V, or a -beta tag)")
                    } else if (env.TAG_NAME) {
                        // Release build (stable tag push) - matches release.yml
                        env.BUILD_TYPE = 'release'
                        env.VERSION = env.TAG_NAME.replaceFirst('^[vV]', '')
                    } else if (env.BRANCH_NAME == 'main') {
                        // Devel build - matches devel.yml
                        // Devel builds are identified by the commit they're built from -
                        // not a release.txt version, not a timestamp
                        env.BUILD_TYPE = 'devel'
                        env.VERSION = sh(script: 'git rev-parse --short=7 HEAD', returnStdout: true).trim()
                    } else {
                        // Other branches exist only as change requests from forks or bots (the project's own branches are never pushed): dev build, never published
                        env.BUILD_TYPE = 'dev'
                        env.VERSION = sh(script: 'date -u +"%Y%m%d%H%M%S"', returnStdout: true).trim() + '-dev'
                    }
                    env.COMMIT_ID = sh(script: 'git rev-parse --short=7 HEAD', returnStdout: true).trim()
                    env.BUILD_EPOCH = sh(script: 'date -u +%s', returnStdout: true).trim()
                    env.BUILD_DATE = sh(script: "date -u -d @${env.BUILD_EPOCH} +\"%Y-%m-%dT%H:%M:%SZ\"", returnStdout: true).trim()
                    // OFFICIAL_SITE (optional): site.txt wins; otherwise use Jenkins credentials or leave empty
                    // Never guess or assume - must be explicitly defined by user
                    env.OFFICIAL_SITE = sh(script: '''
                        if [ -f site.txt ]; then SITE="$(head -n 1 site.txt)"; else SITE="${OFFICIAL_SITE:-}"; fi
                        case "$SITE" in ''|http://*|https://*) ;; *) echo "OFFICIAL_SITE must be an http(s) URL" >&2; exit 1 ;; esac
                        if printf '%s' "$SITE" | grep -q '[^A-Za-z0-9._~:/?#@!&()*+,;=%-]'; then echo "OFFICIAL_SITE has characters outside a URL" >&2; exit 1; fi
                        printf '%s' "$SITE"
                    ''', returnStdout: true).trim()
                }
                sh 'mkdir -p ${BINDIR} ${RELDIR} ${CARGO_CACHE} ${SCCACHE_CACHE} ${CARGO_TARGET}'
                echo "Build type: ${BUILD_TYPE}, Version: ${VERSION}"
            }
        }

        stage('Build Server') {
            parallel {
                // Linux
                stage('Linux AMD64') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target x86_64-unknown-linux-musl && \
                                cp target/x86_64-unknown-linux-musl/release/${PROJECT_NAME} target/x86_64-unknown-linux-musl/release/${PROJECT_NAME}-default && \
                                cargo --config .cargo/release-paths.toml zigbuild --release --features gui --target x86_64-unknown-linux-gnu
                            cp target/x86_64-unknown-linux-musl/release/${PROJECT_NAME}-default ${BINDIR}/${PROJECT_NAME}-linux-amd64
                            cp target/x86_64-unknown-linux-gnu/release/${PROJECT_NAME} ${BINDIR}/${PROJECT_NAME}-gui-linux-amd64
                        '''
                    }
                }
                stage('Linux ARM64') {
                    agent { label 'arm64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target aarch64-unknown-linux-musl && \
                                cp target/aarch64-unknown-linux-musl/release/${PROJECT_NAME} target/aarch64-unknown-linux-musl/release/${PROJECT_NAME}-default && \
                                cargo --config .cargo/release-paths.toml zigbuild --release --features gui --target aarch64-unknown-linux-gnu
                            cp target/aarch64-unknown-linux-musl/release/${PROJECT_NAME}-default ${BINDIR}/${PROJECT_NAME}-linux-arm64
                            cp target/aarch64-unknown-linux-gnu/release/${PROJECT_NAME} ${BINDIR}/${PROJECT_NAME}-gui-linux-arm64
                        '''
                    }
                }
                // Darwin (macOS)
                stage('Darwin AMD64') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target x86_64-apple-darwin && \
                                cp target/x86_64-apple-darwin/release/${PROJECT_NAME} target/x86_64-apple-darwin/release/${PROJECT_NAME}-default && \
                                cargo --config .cargo/release-paths.toml zigbuild --release --features gui --target x86_64-apple-darwin
                            cp target/x86_64-apple-darwin/release/${PROJECT_NAME}-default ${BINDIR}/${PROJECT_NAME}-darwin-amd64
                            cp target/x86_64-apple-darwin/release/${PROJECT_NAME} ${BINDIR}/${PROJECT_NAME}-gui-darwin-amd64
                        '''
                    }
                }
                stage('Darwin ARM64') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target aarch64-apple-darwin && \
                                cp target/aarch64-apple-darwin/release/${PROJECT_NAME} target/aarch64-apple-darwin/release/${PROJECT_NAME}-default && \
                                cargo --config .cargo/release-paths.toml zigbuild --release --features gui --target aarch64-apple-darwin
                            cp target/aarch64-apple-darwin/release/${PROJECT_NAME}-default ${BINDIR}/${PROJECT_NAME}-darwin-arm64
                            cp target/aarch64-apple-darwin/release/${PROJECT_NAME} ${BINDIR}/${PROJECT_NAME}-gui-darwin-arm64
                        '''
                    }
                }
                // Windows
                stage('Windows AMD64') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target x86_64-pc-windows-gnu && \
                                cp target/x86_64-pc-windows-gnu/release/${PROJECT_NAME}.exe target/x86_64-pc-windows-gnu/release/${PROJECT_NAME}-default.exe && \
                                cargo --config .cargo/release-paths.toml build --release --features gui --target x86_64-pc-windows-gnu
                            cp target/x86_64-pc-windows-gnu/release/${PROJECT_NAME}-default.exe ${BINDIR}/${PROJECT_NAME}-windows-amd64.exe
                            cp target/x86_64-pc-windows-gnu/release/${PROJECT_NAME}.exe ${BINDIR}/${PROJECT_NAME}-gui-windows-amd64.exe
                        '''
                    }
                }
                stage('Windows ARM64') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target aarch64-pc-windows-gnullvm && \
                                cp target/aarch64-pc-windows-gnullvm/release/${PROJECT_NAME}.exe target/aarch64-pc-windows-gnullvm/release/${PROJECT_NAME}-default.exe && \
                                cargo --config .cargo/release-paths.toml zigbuild --release --features gui --target aarch64-pc-windows-gnullvm
                            cp target/aarch64-pc-windows-gnullvm/release/${PROJECT_NAME}-default.exe ${BINDIR}/${PROJECT_NAME}-windows-arm64.exe
                            cp target/aarch64-pc-windows-gnullvm/release/${PROJECT_NAME}.exe ${BINDIR}/${PROJECT_NAME}-gui-windows-arm64.exe
                        '''
                    }
                }
                // FreeBSD
                stage('FreeBSD AMD64') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                                -v ${CARGO_TARGET}:/app/target \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo --config .cargo/release-paths.toml zigbuild --release --target x86_64-unknown-freebsd
                            cp target/x86_64-unknown-freebsd/release/${PROJECT_NAME} ${BINDIR}/${PROJECT_NAME}-freebsd-amd64
                        '''
                    }
                }
            }
        }

        stage('Lint') {
            agent { label 'amd64' }
            steps {
                sh '''
                    docker run --rm \
                        --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                        -v ${WORKSPACE}:/app \
                        -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                        -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                        -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                        -v ${CARGO_TARGET}:/app/target \
                        -w /app \
                        casjaysdev/rust:latest \
                        sh -c 'cargo fmt --check && cargo clippy -- -D warnings && if ls tests/*.sh >/dev/null 2>&1; then shellcheck tests/*.sh && shfmt -d -i 2 -ci tests/*.sh; fi'
                '''
            }
        }

        stage('Test') {
            agent { label 'amd64' }
            steps {
                sh '''
                    docker run --rm \
                        --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                        -v ${WORKSPACE}:/app \
                        -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                        -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                        -v ${SCCACHE_CACHE}:/root/.cache/sccache \
                        -v ${CARGO_TARGET}:/app/target \
                        -v ${PROJECT_TMP_DIR}:/tmp/project-tmp \
                        -e TMPDIR=/tmp/project-tmp \
                        -w /app \
                        casjaysdev/rust:latest \
                        sh -c 'set -eu; RUST_VERSION=$(rustc --version | awk '\''{print $2}'\''); case "$RUST_VERSION" in 1.101.*) ;; *) echo "Expected Rust 1.101, found $RUST_VERSION"; exit 1 ;; esac; grep -Fxq '\''edition = "2024"'\'' Cargo.toml; COVDIR=/app/target/coverage; mkdir -p "$COVDIR"; cargo fmt --all -- --check; cargo clippy --workspace --all-targets --all-features -- -D warnings; cargo audit; cargo deny check licenses advisories bans sources; bash scripts/verify-licenses.sh; cargo test --workspace --all-features --verbose; cargo doc --workspace --no-deps; cargo tarpaulin --workspace --all-features --fail-under 60 --out Xml --output-dir "$COVDIR"'
                '''
                sh 'bash tests/run_tests.sh'
            }
        }

        // Security - matches the ci.yml security jobs (secret scan, workflow policy, vulnerability scan, image scan)
        stage('Security') {
            parallel {
                stage('Secret scan') {
                    agent { label 'amd64' }
                    steps {
                        // Scheduled (timer) and manual (user) builds scan the full history with verified results only;
                        // every other build scans the new commit with verified,unknown (the same contract as ci.yml)
                        script {
                            env.SCAN_FULL = (currentBuild.getBuildCauses('hudson.triggers.TimerTrigger$TimerTriggerCause') || currentBuild.getBuildCauses('hudson.model.Cause$UserIdCause')) ? 'true' : 'false'
                        }
                        sh '''
                            if [ "${SCAN_FULL}" = true ] || ! git rev-parse -q --verify HEAD~1 >/dev/null 2>&1; then
                                SCAN_ARGS="--results=verified"
                            else
                                SCAN_ARGS="--since-commit HEAD~1 --results=verified,unknown"
                            fi
                            docker run --rm -v ${WORKSPACE}:/repo -w /repo trufflesecurity/trufflehog:latest@sha256:690ced359cf0dbb746e191ec3e418e0624aeb7af919944128137ce5220e0bdbf \
                                git file://. ${SCAN_ARGS} --exclude-paths=.github/trufflehog-exclude.txt --fail
                        '''
                    }
                }
                stage('Workflow policy') {
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            bad=$(grep -RnE '^[[:space:]]*(-[[:space:]]+)?uses:' .github/ .gitea/ .forgejo/ 2>/dev/null | grep -vE '@[0-9a-f]{40}([[:space:]]|$)|uses:[[:space:]]*[.]/' || true)
                            if [ -n "$bad" ]; then echo "unpinned actions found:"; echo "$bad"; exit 1; fi
                            bad=$(awk '
                              BEGIN { bs = sprintf("%c", 92) }
                              { line = $0; if (substr(line, length(line)) == bs) { buf = buf substr(line, 1, length(line) - 1); next }; line = buf line; buf = "" }
                              line ~ /docker run|docker[.]image[(]|agent[[:space:]]*[{][[:space:]]*docker|image[[:space:]]+[^[:space:]]/ {
                                n = split(line, t, /[[:space:]]+/)
                                for (i = 1; i <= n; i++) {
                                  r = t[i]; gsub("[^-A-Za-z0-9._/:@$]", "", r)
                                  if (r ~ "^[a-z0-9][a-z0-9._-]*([/][a-z0-9][a-z0-9._-]*)*(:[A-Za-z0-9._-]+)?(@sha256:[0-9a-f]+)?$" && r ~ "[/:]" && r !~ "@sha256:" && r != "casjaysdev/rust:latest" && r != "casjaysdev/go:latest" && r !~ "^local/") print FILENAME ":" FNR ": " r
                                }
                              }
                            ' Jenkinsfile)
                            if [ -n "$bad" ]; then echo "unpinned images found:"; echo "$bad"; exit 1; fi
                        '''
                    }
                }
                stage('Vulnerability scan') {
                    when { expression { fileExists('Cargo.lock') } }
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker run --rm \
                                -v ${WORKSPACE}:/app \
                                -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                                -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                                -w /app \
                                casjaysdev/rust:latest \
                                cargo audit
                        '''
                    }
                }
                stage('Image scan') {
                    when { expression { fileExists('docker/Dockerfile') } }
                    agent { label 'amd64' }
                    steps {
                        sh '''
                            docker build -t local/scan-target:ci -f docker/Dockerfile --build-arg PROJECT_ORG="${PROJECT_ORG}" --build-arg PROJECT_NAME="${PROJECT_NAME}" --build-arg VERSION=ci --build-arg COMMIT_ID="${COMMIT_ID}" --build-arg BUILD_EPOCH="${BUILD_EPOCH}" .
                            bash tests/image_check.sh local/scan-target:ci
                            docker run --rm -v /var/run/docker.sock:/var/run/docker.sock aquasec/trivy:latest@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36 \
                                image --exit-code 1 --severity CRITICAL,HIGH local/scan-target:ci
                        '''
                    }
                    post {
                        always {
                            sh 'docker rmi local/scan-target:ci || true'
                        }
                    }
                }
            }
        }

        // Stable Release - matches release.yml (tag push only)
        stage('Release: Stable') {
            agent { label 'amd64' }
            when {
                expression { env.BUILD_TYPE == 'release' }
            }
            steps {
                sh '''
                    echo "${VERSION}" > ${RELDIR}/version.txt

                    for f in ${BINDIR}/${PROJECT_NAME}-*; do
                        [ -f "$f" ] || continue
                        cp "$f" ${RELDIR}/
                    done

                    tar --exclude='.git' --exclude='.github' --exclude='.gitea' \
                        --exclude='.forgejo' --exclude='.claude/settings.local.json' --exclude='.claude/*.lock' --exclude='.claude/backups' --exclude='.claude/cache' --exclude='.claude/history.jsonl' --exclude='.cursor/settings.json' --exclude='.windsurf/settings.json' --exclude='CLAUDE.local.md' --exclude='./volumes' --exclude='releases' --exclude='binaries' \
                        --exclude='*.tar.gz' --exclude='target' \
                        -czf ${RELDIR}/${PROJECT_NAME}-${VERSION}-source.tar.gz .
                '''
                sh '''
                    docker run --rm \
                        --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                        -v ${WORKSPACE}:/app \
                        -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                        -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                        -w /app \
                        casjaysdev/rust:latest \
                        sh -c 'cargo cyclonedx --format json --override-filename bom'
                    cp bom.cdx.json ${RELDIR}/${PROJECT_NAME}-bom.json
                '''
                sh '''
                    cd ${RELDIR}
                    FILES="$(ls)"
                    sha256sum $FILES > sha256.txt
                    sha512sum $FILES > sha512.txt
                '''
                sh 'mkdir -p "${ARCHIVE_DIR}" && cp -a "${RELDIR}/." "${ARCHIVE_DIR}/"'
                archiveArtifacts artifacts: "${ARCHIVE_DIR}/*", fingerprint: true
            }
        }

        // Beta Release - matches beta.yml (*-beta tag only)
        stage('Release: Beta') {
            agent { label 'amd64' }
            when {
                expression { env.BUILD_TYPE == 'beta' }
            }
            steps {
                sh '''
                    echo "${VERSION}" > ${RELDIR}/version.txt

                    for f in ${BINDIR}/${PROJECT_NAME}-*; do
                        [ -f "$f" ] || continue
                        cp "$f" ${RELDIR}/
                    done

                    tar --exclude='.git' --exclude='.github' --exclude='.gitea' \
                        --exclude='.forgejo' --exclude='.claude/settings.local.json' --exclude='.claude/*.lock' --exclude='.claude/backups' --exclude='.claude/cache' --exclude='.claude/history.jsonl' --exclude='.cursor/settings.json' --exclude='.windsurf/settings.json' --exclude='CLAUDE.local.md' --exclude='./volumes' --exclude='releases' --exclude='binaries' \
                        --exclude='*.tar.gz' --exclude='target' \
                        -czf ${RELDIR}/${PROJECT_NAME}-${VERSION}-source.tar.gz .
                '''
                sh '''
                    docker run --rm \
                        --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                        -v ${WORKSPACE}:/app \
                        -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                        -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                        -w /app \
                        casjaysdev/rust:latest \
                        sh -c 'cargo cyclonedx --format json --override-filename bom'
                    cp bom.cdx.json ${RELDIR}/${PROJECT_NAME}-bom.json
                '''
                sh '''
                    cd ${RELDIR}
                    FILES="$(ls)"
                    sha256sum $FILES > sha256.txt
                    sha512sum $FILES > sha512.txt
                '''
                sh 'mkdir -p "${ARCHIVE_DIR}" && cp -a "${RELDIR}/." "${ARCHIVE_DIR}/"'
                archiveArtifacts artifacts: "${ARCHIVE_DIR}/*", fingerprint: true
            }
        }

        // Devel Release - matches devel.yml (main + scheduled)
        stage('Release: Devel') {
            agent { label 'amd64' }
            when {
                expression { env.BUILD_TYPE == 'devel' }
            }
            steps {
                sh '''
                    echo "${VERSION}" > ${RELDIR}/version.txt

                    for f in ${BINDIR}/${PROJECT_NAME}-*; do
                        [ -f "$f" ] || continue
                        cp "$f" ${RELDIR}/
                    done

                    tar --exclude='.git' --exclude='.github' --exclude='.gitea' \
                        --exclude='.forgejo' --exclude='.claude/settings.local.json' --exclude='.claude/*.lock' --exclude='.claude/backups' --exclude='.claude/cache' --exclude='.claude/history.jsonl' --exclude='.cursor/settings.json' --exclude='.windsurf/settings.json' --exclude='CLAUDE.local.md' --exclude='./volumes' --exclude='releases' --exclude='binaries' \
                        --exclude='*.tar.gz' --exclude='target' \
                        -czf ${RELDIR}/${PROJECT_NAME}-${VERSION}-source.tar.gz .
                '''
                sh '''
                    docker run --rm \
                        --name "${PROJECT_NAME}-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n' | cut -c1-8)" \
                        -v ${WORKSPACE}:/app \
                        -v ${CARGO_CACHE}/registry:/usr/local/share/cargo/registry \
                        -v ${CARGO_CACHE}/git:/usr/local/share/cargo/git \
                        -w /app \
                        casjaysdev/rust:latest \
                        sh -c 'cargo cyclonedx --format json --override-filename bom'
                    cp bom.cdx.json ${RELDIR}/${PROJECT_NAME}-bom.json
                '''
                sh '''
                    cd ${RELDIR}
                    FILES="$(ls)"
                    sha256sum $FILES > sha256.txt
                    sha512sum $FILES > sha512.txt
                '''
                sh 'mkdir -p "${ARCHIVE_DIR}" && cp -a "${RELDIR}/." "${ARCHIVE_DIR}/"'
                archiveArtifacts artifacts: "${ARCHIVE_DIR}/*", fingerprint: true
            }
        }

        // Docker - matches docker.yml (eligible code-changing pushes to main, version tags and *-beta tags; documentation-only pushes are skipped)
        stage('Docker') {
            agent { label 'amd64' }
            when {
                anyOf {
                    branch 'main'
                    buildingTag()
                }
            }
            steps {
                script {
                    def tags = "-t ${REGISTRY}:${COMMIT_ID}"

                    if (env.BUILD_TYPE == 'release') {
                        // Release tag - version, latest, YYMM
                        def yymm = new Date().format('yyMM')
                        tags += " -t ${REGISTRY}:${VERSION}"
                        tags += " -t ${REGISTRY}:latest"
                        tags += " -t ${REGISTRY}:${yymm}"
                    } else if (env.BUILD_TYPE == 'beta') {
                        // *-beta tag - beta tag; all builds already carry the commit-id tag.
                        // :devel is tagged separately by the dedicated Docker Devel stage below.
                        tags += " -t ${REGISTRY}:beta"
                    }

                    // Login to container registry
                    // Works with: ghcr.io, registry.gitlab.com, gitea/forgejo, docker.io
                    withCredentials([string(credentialsId: env.GIT_CREDENTIALS_ID, variable: 'GIT_TOKEN')]) {
                        sh """
                            echo "\${GIT_TOKEN}" | docker login ${REGISTRY.split('/')[0]} -u ${PROJECT_ORG} --password-stdin
                        """
                    }

                    // Build multi-arch with OCI labels and manifest annotations
                    sh """
                        docker buildx create --name multiarch-builder --use 2>/dev/null || docker buildx use multiarch-builder
                        docker buildx build \
                            -f docker/Dockerfile \
                            --platform linux/amd64,linux/arm64 \
                            --build-arg VERSION="${VERSION}" \
                            --build-arg COMMIT_ID="${COMMIT_ID}" \
                            --build-arg OFFICIAL_SITE="${OFFICIAL_SITE}" \
                            --build-arg PROJECT_ORG="${PROJECT_ORG}" \
                            --build-arg PROJECT_NAME="${PROJECT_NAME}" \
                            --build-arg BUILD_DATE="${BUILD_DATE}" \
                            --build-arg BUILD_EPOCH="${BUILD_EPOCH}" \
                            --label "org.opencontainers.image.vendor=${PROJECT_ORG}" \
                            --label "org.opencontainers.image.authors=${PROJECT_ORG}" \
                            --label "org.opencontainers.image.title=${PROJECT_NAME}" \
                            --label "org.opencontainers.image.base.name=${PROJECT_NAME}" \
                            --label "org.opencontainers.image.description=${PROJECT_NAME} - standard image (alpine)" \
                            --label "org.opencontainers.image.licenses=GPL-3.0-or-later" \
                            --label "org.opencontainers.image.version=${VERSION}" \
                            --label "org.opencontainers.image.created=${BUILD_DATE}" \
                            --label "org.opencontainers.image.revision=${COMMIT_ID}" \
                            --label "org.opencontainers.image.url=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --label "org.opencontainers.image.source=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --label "org.opencontainers.image.documentation=${DOCS_URL}" \
                            --label "maintainer=${PROJECT_ORG}" \
                            --label "org.opencontainers.image.schema-version=${VERSION}" \
                            --label "org.opencontainers.image.vcs-type=Git" \
                            --label "com.github.containers.toolbox=false" \
                            --annotation "manifest:org.opencontainers.image.vendor=${PROJECT_ORG}" \
                            --annotation "manifest:org.opencontainers.image.authors=${PROJECT_ORG}" \
                            --annotation "manifest:org.opencontainers.image.title=${PROJECT_NAME}" \
                            --annotation "manifest:org.opencontainers.image.base.name=${PROJECT_NAME}" \
                            --annotation "manifest:org.opencontainers.image.description=${PROJECT_NAME} - standard image (alpine)" \
                            --annotation "manifest:org.opencontainers.image.licenses=GPL-3.0-or-later" \
                            --annotation "manifest:org.opencontainers.image.version=${VERSION}" \
                            --annotation "manifest:org.opencontainers.image.created=${BUILD_DATE}" \
                            --annotation "manifest:org.opencontainers.image.revision=${COMMIT_ID}" \
                            --annotation "manifest:org.opencontainers.image.url=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --annotation "manifest:org.opencontainers.image.source=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --annotation "manifest:org.opencontainers.image.documentation=${DOCS_URL}" \
                            --annotation "manifest:maintainer=${PROJECT_ORG}" \
                            --annotation "manifest:org.opencontainers.image.schema-version=${VERSION}" \
                            --annotation "manifest:org.opencontainers.image.vcs-type=Git" \
                            --annotation "manifest:com.github.containers.toolbox=false" \
                            ${tags} \
                            --push \
                            .
                    """
                    if (env.DOCKER_USERNAME) {
                        withCredentials([string(credentialsId: 'DOCKER_TOKEN', variable: 'DOCKER_TOKEN')]) {
                            sh """
                                printf '%s' "\$DOCKER_TOKEN" | docker login "\${DOCKER_REGISTRY:-docker.io}" -u "\$DOCKER_USERNAME" --password-stdin
                                DEST="\$(printf '%s' "\${DOCKER_REGISTRY:-docker.io}/\${DOCKER_ORG:-\$DOCKER_USERNAME}/${INTERNAL_NAME}" | tr '[:upper:]' '[:lower:]')"
                                for ref in ${tags}; do [ "\$ref" = -t ] || docker buildx imagetools create -t "\$DEST:\${ref##*:}" "\$ref"; done
                            """
                        }
                    }
                }
            }
        }

        // Docker Devel - dedicated stage, never folded into the Docker stage above;
        // runs on eligible code-changing pushes to main plus the daily cron trigger, builds
        // docker/Dockerfile.dev, always overwrites the static :devel tag
        stage('Docker Devel') {
            agent { label 'amd64' }
            when {
                branch 'main'
            }
            steps {
                script {
                    // Login to container registry
                    withCredentials([string(credentialsId: env.GIT_CREDENTIALS_ID, variable: 'GIT_TOKEN')]) {
                        sh """
                            echo "\${GIT_TOKEN}" | docker login ${REGISTRY.split('/')[0]} -u ${PROJECT_ORG} --password-stdin
                        """
                    }

                    // Build multi-arch devel image with OCI labels and manifest annotations
                    sh """
                        docker buildx create --name multiarch-builder --use 2>/dev/null || docker buildx use multiarch-builder
                        docker buildx build \
                            -f docker/Dockerfile.dev \
                            --platform linux/amd64,linux/arm64 \
                            --build-arg VERSION="${VERSION}" \
                            --build-arg COMMIT_ID="${COMMIT_ID}" \
                            --build-arg OFFICIAL_SITE="${OFFICIAL_SITE}" \
                            --build-arg PROJECT_ORG="${PROJECT_ORG}" \
                            --build-arg PROJECT_NAME="${PROJECT_NAME}" \
                            --build-arg BUILD_DATE="${BUILD_DATE}" \
                            --build-arg BUILD_EPOCH="${BUILD_EPOCH}" \
                            --label "org.opencontainers.image.vendor=${PROJECT_ORG}" \
                            --label "org.opencontainers.image.authors=${PROJECT_ORG}" \
                            --label "org.opencontainers.image.title=${PROJECT_NAME}" \
                            --label "org.opencontainers.image.base.name=${PROJECT_NAME}" \
                            --label "org.opencontainers.image.description=${PROJECT_NAME} - development image (alpine, debug mode)" \
                            --label "org.opencontainers.image.licenses=GPL-3.0-or-later" \
                            --label "org.opencontainers.image.created=${BUILD_DATE}" \
                            --label "org.opencontainers.image.revision=${COMMIT_ID}" \
                            --label "org.opencontainers.image.url=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --label "org.opencontainers.image.source=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --label "org.opencontainers.image.documentation=${DOCS_URL}" \
                            --label "maintainer=${PROJECT_ORG}" \
                            --label "org.opencontainers.image.schema-version=${VERSION}" \
                            --label "org.opencontainers.image.vcs-type=Git" \
                            --label "com.github.containers.toolbox=false" \
                            --annotation "manifest:org.opencontainers.image.vendor=${PROJECT_ORG}" \
                            --annotation "manifest:org.opencontainers.image.authors=${PROJECT_ORG}" \
                            --annotation "manifest:org.opencontainers.image.title=${PROJECT_NAME}" \
                            --annotation "manifest:org.opencontainers.image.base.name=${PROJECT_NAME}" \
                            --annotation "manifest:org.opencontainers.image.description=${PROJECT_NAME} - development image (alpine, debug mode)" \
                            --annotation "manifest:org.opencontainers.image.licenses=GPL-3.0-or-later" \
                            --annotation "manifest:org.opencontainers.image.created=${BUILD_DATE}" \
                            --annotation "manifest:org.opencontainers.image.revision=${COMMIT_ID}" \
                            --annotation "manifest:org.opencontainers.image.url=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --annotation "manifest:org.opencontainers.image.source=https://${GIT_FQDN}/${PROJECT_ORG}/${INTERNAL_NAME}" \
                            --annotation "manifest:org.opencontainers.image.documentation=${DOCS_URL}" \
                            --annotation "manifest:maintainer=${PROJECT_ORG}" \
                            --annotation "manifest:org.opencontainers.image.schema-version=${VERSION}" \
                            --annotation "manifest:org.opencontainers.image.vcs-type=Git" \
                            --annotation "manifest:com.github.containers.toolbox=false" \
                            -t ${REGISTRY}:devel \
                            --push \
                            .
                    """
                    if (env.DOCKER_USERNAME) {
                        withCredentials([string(credentialsId: 'DOCKER_TOKEN', variable: 'DOCKER_TOKEN')]) {
                            sh """
                                printf '%s' "\$DOCKER_TOKEN" | docker login "\${DOCKER_REGISTRY:-docker.io}" -u "\$DOCKER_USERNAME" --password-stdin
                                DEST="\$(printf '%s' "\${DOCKER_REGISTRY:-docker.io}/\${DOCKER_ORG:-\$DOCKER_USERNAME}/${INTERNAL_NAME}" | tr '[:upper:]' '[:lower:]')"
                                for ref in ${REGISTRY}:devel; do [ "\$ref" = -t ] || docker buildx imagetools create -t "\$DEST:\${ref##*:}" "\$ref"; done
                            """
                        }
                    }
                }
            }
        }

    }

    post {
        always {
            // Removes the disposable workspace, the binaries/ staging included, after archiveArtifacts.
            cleanWs()
        }
    }
}
