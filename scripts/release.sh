#!/usr/bin/env bash
#
# scripts/release.sh —— 把本仓库的产物发布到公司内部源服务器：
#
#   Docker 镜像  →  内网 Harbor：zhcoder-docker-registry.com:8000（项目名见 RELEASE_REPO）
#   SDK (crate)  →  内部 kellnr：http://192.168.2.12:16444（registry 名见 KELLNR_REGISTRY）
#
# 两个目标相互独立，可以单独发布。版本号各取其是：
#   镜像版本 = 根 Cargo.toml 的 [workspace.package].version
#   SDK 版本 = crates/cognivance-artifact-client 与 crates/artifact-contract 的 [package].version（两者必须一致）
#
# 用法：
#   bash scripts/release.sh [all|sdk|images] [选项]
#
# 选项：
#   --dry-run        只校验、不落地：镜像只构建与冒烟、不推送；SDK 走 cargo publish --dry-run
#   --latest         额外推送可变的 :latest（默认不推——下游应固定版本号或 sha 标签）
#   --skip-existing  目标版本 / 镜像标签已在服务器上时跳过，而不是报错（用于续跑中断的发布）
#   --yes            不做交互确认（非交互环境必须显式给出）
#   --allow-dirty    工作区有未提交改动时仍然发布（真实发布不要用）
#   -h, --help       显示本说明
#
# 凭证（脚本不接收、不打印任何口令）：
#   kellnr：export CARGO_REGISTRIES_KELLNR_TOKEN=...，或先 cargo login --registry kellnr
#   Harbor ：先 docker login zhcoder-docker-registry.com:8000
#
# 可用环境变量覆盖默认值：KELLNR_REGISTRY、KELLNR_URL、RELEASE_REGISTRY、RELEASE_REPO。
#
# 发布纪律：
#   * kellnr 上的 crate 版本发布后不可覆盖、不可删除；本脚本对镜像的版本标签同样拒绝覆盖。
#     出问题的版本只能升版本号重发。
#   * 先发镜像、后发 SDK：镜像构建是最容易失败的一步，失败时不会留下已发布的 SDK 版本。
#     任一半完成后中断，用 --skip-existing 续跑。
#   * 本脚本不创建 git tag。注意：推送 v* tag 会触发 .github/workflows/release.yml，
#     把镜像发到公网 GHCR（见 plan.md）。

set -euo pipefail

KELLNR_REGISTRY="${KELLNR_REGISTRY:-kellnr}"
KELLNR_URL="${KELLNR_URL:-http://192.168.2.12:16444}"
RELEASE_REGISTRY="${RELEASE_REGISTRY:-zhcoder-docker-registry.com:8000}"
RELEASE_REPO="${RELEASE_REPO:-cognivance}"

# 发布顺序固定：client 依赖 contract 的已发布版本。
SDK_CRATES=(artifact-contract cognivance-artifact-client)
IMAGE_NAMES=(artifact-api artifact-worker)

TARGET=all
DRY_RUN=false
LATEST=false
SKIP_EXISTING=false
ASSUME_YES=false
ALLOW_DIRTY=false

usage() {
    # 取出文件头部的注释块作为帮助文本。
    sed -n '3,/^set -euo pipefail/p' "$0" | sed '$d' | sed -E 's/^# ?//'
}

if [ -t 1 ]; then
    log() { printf '\033[1;34m[release]\033[0m %s\n' "$*"; }
    warn() { printf '\033[1;33m[release]\033[0m %s\n' "$*" >&2; }
else
    log() { printf '[release] %s\n' "$*"; }
    warn() { printf '[release] %s\n' "$*" >&2; }
fi
die() { printf '[release] 错误: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        all | sdk | images) TARGET="$1" ;;
        --dry-run) DRY_RUN=true ;;
        --latest) LATEST=true ;;
        --skip-existing) SKIP_EXISTING=true ;;
        --yes) ASSUME_YES=true ;;
        --allow-dirty) ALLOW_DIRTY=true ;;
        -h | --help) usage; exit 0 ;;
        *) die "未知参数 '$1'（--help 查看用法）" ;;
    esac
    shift
done

# ── 预检 ─────────────────────────────────────────────────────────────────

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

for tool in git curl; do
    command -v "$tool" >/dev/null 2>&1 || die "缺少命令：$tool"
done
if [ "$TARGET" != images ]; then
    command -v cargo >/dev/null 2>&1 || die "缺少命令：cargo"
fi
if [ "$TARGET" != sdk ]; then
    command -v docker >/dev/null 2>&1 || die "缺少命令：docker"
    docker buildx version >/dev/null 2>&1 || die "docker buildx 不可用（脚本用 imagetools inspect 核对远端标签）"
fi

SHA="$(git rev-parse HEAD)" || die "不在 git 仓库里"
SHORT_SHA="$(git rev-parse --short=12 HEAD)"
BRANCH="$(git rev-parse --abbrev-ref HEAD)"
DIRTY="$(git status --porcelain)"
DIRTY_ARG=()
if [ -n "$DIRTY" ]; then
    if $DRY_RUN; then
        warn "工作区有未提交改动：dry-run 照常进行，但真实发布会拒绝。"
        DIRTY_ARG=(--allow-dirty)
    elif $ALLOW_DIRTY; then
        warn "工作区有未提交改动：已按 --allow-dirty 继续（发布内容与任何提交都不对应）。"
        DIRTY_ARG=(--allow-dirty)
    else
        die "工作区有未提交改动。先提交（发布内容必须对应一个提交），或确认无误后加 --allow-dirty。"
    fi
fi

# [package] 段里的 version = "x.y.z"（不认 version.workspace = true）。
crate_version() {
    awk '
        /^\[package\]/ { in_package = 1; next }
        /^\[/ { in_package = 0 }
        in_package && /^version[[:space:]]*=/ {
            line = $0
            sub(/.*version[[:space:]]*=[[:space:]]*"/, "", line)
            sub(/".*/, "", line)
            print line
            exit
        }
    ' "$1/Cargo.toml"
}

# 根 Cargo.toml 的 [workspace.package].version（服务端全部 crate 共用）。
workspace_version() {
    awk '
        /^\[workspace\.package\]/ { in_section = 1; next }
        /^\[/ { in_section = 0 }
        in_section && /^version[[:space:]]*=/ {
            line = $0
            sub(/.*version[[:space:]]*=[[:space:]]*"/, "", line)
            sub(/".*/, "", line)
            print line
            exit
        }
    ' Cargo.toml
}

assert_semver() {
    printf '%s' "$2" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$' \
        || die "$1 不是合法的语义化版本：'$2'"
}

IMAGE_VERSION="$(workspace_version)"
assert_semver "镜像版本（Cargo.toml [workspace.package].version）" "$IMAGE_VERSION"
SDK_VERSION=""
if [ "$TARGET" != images ]; then
    CLIENT_VERSION="$(crate_version crates/cognivance-artifact-client)"
    CONTRACT_VERSION="$(crate_version crates/artifact-contract)"
    assert_semver "cognivance-artifact-client 版本" "$CLIENT_VERSION"
    assert_semver "artifact-contract 版本" "$CONTRACT_VERSION"
    [ "$CLIENT_VERSION" = "$CONTRACT_VERSION" ] \
        || die "SDK 两个 crate 的版本不一致：cognivance-artifact-client=$CLIENT_VERSION，artifact-contract=$CONTRACT_VERSION。两者成对发布，必须相同。"
    SDK_VERSION="$CLIENT_VERSION"
    # client 对 contract 的版本依赖来自 workspace 依赖表；它必须等于即将发布的 contract 版本，
    # 否则调用方会解析到另一个 contract 版本。
    PINNED="$(sed -nE 's/^artifact-contract = \{ path = "crates\/artifact-contract", version = "([^"]+)".*$/\1/p' Cargo.toml)"
    [ -n "$PINNED" ] || die "Cargo.toml 的 [workspace.dependencies] 里找不到 artifact-contract 的版本声明。"
    [ "$PINNED" = "$CONTRACT_VERSION" ] \
        || die "Cargo.toml 里 artifact-contract 的版本依赖是 '$PINNED'，与 contract 即将发布的版本 '$CONTRACT_VERSION' 不一致。"
fi

# 发布计划先摆出来，再问一次。
log "目标        : $TARGET（dry-run: $DRY_RUN）"
log "提交        : $BRANCH@$SHORT_SHA$([ -n "$DIRTY" ] && printf '（含未提交改动）')"
if [ "$TARGET" != images ]; then
    log "SDK         : ${SDK_CRATES[*]} @ $SDK_VERSION → $KELLNR_URL（registry '$KELLNR_REGISTRY'）"
fi
if [ "$TARGET" != sdk ]; then
    log "镜像        : ${IMAGE_NAMES[*]} @ $IMAGE_VERSION → $RELEASE_REGISTRY/$RELEASE_REPO"
    log "镜像标签    : $IMAGE_VERSION、$IMAGE_VERSION-g$SHORT_SHA$($LATEST && printf '、latest')"
fi

if ! $DRY_RUN && ! $ASSUME_YES; then
    [ -t 0 ] || die "非交互环境：确认后请加 --yes。"
    printf '确认发布到内部源？[y/N] '
    read -r answer
    case "$answer" in y | Y | yes) ;; *) die "已取消。" ;; esac
fi

# ── 镜像 → 内网 Harbor ────────────────────────────────────────────────────

image_ref() { printf '%s/%s/%s' "$RELEASE_REGISTRY" "$RELEASE_REPO" "$1"; }

# 0 = 标签已存在；1 = 不存在；2 = 无法判断（网络 / 未登录 / 项目不存在）。
remote_tag_exists() {
    local output
    if output="$(docker buildx imagetools inspect "$1" 2>&1 >/dev/null)"; then
        return 0
    fi
    case "$output" in
        *"not found"* | *"NAME_UNKNOWN"* | *"MANIFEST_UNKNOWN"*) return 1 ;;
    esac
    printf '%s\n' "$output" >&2
    return 2
}

# 决定一个标签怎么处理，并返回：0 = 推送，1 = 跳过（已存在且允许跳过）。不可覆盖时直接失败。
plan_tag() { # plan_tag <ref:tag> <mutable>
    local state
    set +e
    remote_tag_exists "$1"
    state=$?
    set -e
    case $state in
        0)
            if $2; then
                log "  $1：已存在，可变标签，覆盖"
            elif $SKIP_EXISTING; then
                log "  $1：已存在，跳过"
                return 1
            else
                die "$1 已存在于服务器。版本标签不可覆盖：请升版本号；若这是续跑中断的发布，加 --skip-existing。"
            fi
            ;;
        1) log "  $1：不存在，推送" ;;
        2)
            # 网络错误、未登录、项目不存在或无权限都走到这里；具体报错已由 docker 打印在上方。
            printf '%s\n' \
                "无法确认 $1 在服务器上的状态。常见原因：" \
                "  * 还没有 docker login $RELEASE_REGISTRY；" \
                "  * Harbor 项目 '$RELEASE_REPO' 尚未创建，或当前 docker 账号对它没有权限——" \
                "    Harbor 对不存在或无权的项目返回 401 Unauthorized，而不是 not found。" \
                "请让 Harbor 管理员创建项目并授权，或用 RELEASE_REPO=<已有项目> 覆盖项目名。" >&2
            exit 1
            ;;
    esac
    return 0
}

# 入口必须是镜像里的二进制，而不是 shell：未知命令以 1 退出（与 CI 的冒烟一致）。
smoke_image() {
    local code
    set +e
    docker run --rm "$1" __release_smoke_no_such_command__ >/dev/null 2>&1
    code=$?
    set -e
    [ "$code" -eq 1 ] || die "镜像 $1 冒烟失败：未知命令应退出 1，实际 $code。"
}

release_images() {
    local name ref tag dockerfile index action digest
    local tags=("$IMAGE_VERSION" "$IMAGE_VERSION-g$SHORT_SHA")
    local mutables=(false false)
    $LATEST && tags+=("latest") && mutables+=(true)

    # 先把全部标签核对一遍并定好计划，再去花几分钟构建。
    local plan=()
    for name in "${IMAGE_NAMES[@]}"; do
        ref="$(image_ref "$name")"
        index=0
        for tag in "${tags[@]}"; do
            if plan_tag "$ref:$tag" "${mutables[$index]}"; then
                plan+=(push)
            else
                plan+=(skip)
            fi
            index=$((index + 1))
        done
    done

    index=0
    for name in "${IMAGE_NAMES[@]}"; do
        ref="$(image_ref "$name")"
        dockerfile=Dockerfile
        [ "$name" = artifact-worker ] && dockerfile=Dockerfile.worker
        local tag_args=()
        for tag in "${tags[@]}"; do
            tag_args+=(-t "$ref:$tag")
        done
        log "构建 $ref（$dockerfile，与 CI 相同的构建参数）"
        docker build --build-arg "ARTIFACT_GIT_SHA=$SHA" -f "$dockerfile" "${tag_args[@]}" .
        smoke_image "$ref:$IMAGE_VERSION"

        for tag in "${tags[@]}"; do
            action="${plan[$index]}"
            index=$((index + 1))
            [ "$action" = push ] || continue
            if $DRY_RUN; then
                log "dry-run：不推送 $ref:$tag"
                continue
            fi
            docker push "$ref:$tag"
            digest="$(docker buildx imagetools inspect "$ref:$tag" | sed -n 's/^Digest:[[:space:]]*//p')"
            [ -n "$digest" ] || die "$ref:$tag 推送命令已返回，但在服务器上查不到；请人工核对后再续跑。"
            log "  已推送 $ref:$tag（$digest）"
        done
    done

    log "下游 compose 可用的镜像变量："
    for name in "${IMAGE_NAMES[@]}"; do
        printf '  IMAGE_%s=%s\n' \
            "$(printf '%s' "$name" | tr '[:lower:]' '[:upper:]' | tr '-' '_')" "$(image_ref "$name"):$IMAGE_VERSION"
    done
}

# ── SDK → 内部 kellnr ────────────────────────────────────────────────────

# sparse index 里 crate 的路径：1 / 2 / 3 个字符的名字有专用目录，其余取前两段。
kellnr_index_path() {
    local name
    name="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
    case "${#name}" in
        1) printf '1/%s' "$name" ;;
        2) printf '2/%s' "$name" ;;
        3) printf '3/%s/%s' "${name:0:1}" "$name" ;;
        *) printf '%s/%s/%s' "${name:0:2}" "${name:2:2}" "$name" ;;
    esac
}

# 0 = 该版本已在服务器上；1 = 不在。访问不了服务器直接失败（不要把网络错误当成“未发布”）。
kellnr_has_version() { # kellnr_has_version <crate> <version>
    local url body code found
    url="$KELLNR_URL/api/v1/crates/$(kellnr_index_path "$1")"
    body="$(mktemp)"
    code="$(curl -sS -m 20 -o "$body" -w '%{http_code}' -H 'Accept: text/plain' "$url" 2>/dev/null || printf '000')"
    case "$code" in
        200) ;;
        404) rm -f "$body"; return 1 ;;
        *) rm -f "$body"; die "访问 kellnr 失败（HTTP $code）：$url" ;;
    esac
    found=1
    if grep -q "\"vers\":\"$2\"" "$body"; then
        found=0
    fi
    rm -f "$body"
    return "$found"
}

cargo_token_present() {
    local variable credentials
    variable="CARGO_REGISTRIES_$(printf '%s' "$KELLNR_REGISTRY" | tr '[:lower:]' '[:upper:]' | tr '-' '_')_TOKEN"
    [ -n "${!variable:-}" ] && return 0
    credentials="${CARGO_HOME:-$HOME/.cargo}/credentials.toml"
    [ -f "$credentials" ] && grep -qE "^\[registries\.$KELLNR_REGISTRY\]" "$credentials"
}

publish_crate() { # publish_crate <crate>
    local crate="$1"
    local args=(publish -p "$crate" --registry "$KELLNR_REGISTRY" --locked)
    if kellnr_has_version "$crate" "$SDK_VERSION"; then
        if $SKIP_EXISTING; then
            log "跳过 $crate@$SDK_VERSION：服务器上已存在"
            return 0
        elif $DRY_RUN; then
            warn "$crate@$SDK_VERSION 已在服务器上：真实发布会在这里拒绝（或用 --skip-existing 跳过）。"
        else
            die "$crate@$SDK_VERSION 已在 kellnr 上。已发布的 crate 版本不可覆盖或删除：请升版本号；若这是续跑中断的发布，加 --skip-existing。"
        fi
    fi
    $DRY_RUN && args+=(--dry-run)
    cargo "${args[@]}" ${DIRTY_ARG[@]+"${DIRTY_ARG[@]}"}
    if ! $DRY_RUN; then
        kellnr_has_version "$crate" "$SDK_VERSION" \
            || die "$crate@$SDK_VERSION 发布命令已返回，但在 kellnr 上查不到；请人工核对后再续跑。"
        log "已发布 $crate@$SDK_VERSION"
    fi
}

release_sdk() {
    if $DRY_RUN; then
        cargo_token_present || warn "未检测到 kellnr 凭证：dry-run 可能仍然通过，真实发布需要 CARGO_REGISTRIES_KELLNR_TOKEN 或 cargo login。"
    else
        cargo_token_present || die "缺少 kellnr 凭证：export CARGO_REGISTRIES_KELLNR_TOKEN=... 或 cargo login --registry $KELLNR_REGISTRY"
    fi

    publish_crate artifact-contract

    # client 依赖 contract 的**已发布版本**：cargo 在校验构建时从 registry 解析它。
    if $DRY_RUN && ! kellnr_has_version artifact-contract "$SDK_VERSION"; then
        log "dry-run：artifact-contract@$SDK_VERSION 尚未发布，cargo 无法从 registry 解析 client 的版本依赖；改为 cargo check。"
        cargo check -p cognivance-artifact-client --all-features --locked
        return 0
    fi
    publish_crate cognivance-artifact-client
}

# ── 执行 ─────────────────────────────────────────────────────────────────

case "$TARGET" in
    all) release_images; release_sdk ;;
    images) release_images ;;
    sdk) release_sdk ;;
esac

log "完成（dry-run: $DRY_RUN）。"
