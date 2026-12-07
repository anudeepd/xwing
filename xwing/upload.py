"""X-wing's adapter over the durable chunked upload engine.

Everything protocol-level (sessions, byte ranges, retry semantics, resume)
lives in :mod:`xwing.upload_engine`. This module only supplies what is
xwing-specific:

* :class:`LocalFileSink` - staged writes to the destination filesystem via
  ``os.pwrite``, published with ``os.replace``.
* the init policy - filename sanitising, ``.env`` rejection, destination
  directory validation, ignored system files.
* audit recording on completion.
"""

import asyncio
import json
import logging
import os
import stat
import time
from collections import deque
from pathlib import Path
from typing import Any
from urllib.parse import unquote

import anyio
from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import JSONResponse

from . import audit_store
from .auth import get_user, require_perm
from .config import Settings
from .files import (
    filesystem_failure,
    is_ignored_system_file,
    is_within_root,
    safe_path,
)
from .upload_engine import (
    AuthContext,
    UploadSink,
    UploadStore,
    UploadTarget,
    create_upload_router as create_engine_router,
    staging_name,
)

logger = logging.getLogger(__name__)


def _filesystem_http_error(exc: OSError, fallback: str) -> HTTPException:
    failure = filesystem_failure(exc, fallback)
    return HTTPException(status_code=failure.status_code, detail=failure.detail)


def _read_umask() -> int:
    # Round trip once at import (startup, before any request threads exist):
    # os.umask can only be read by setting it, which is not thread safe later.
    mask = os.umask(
        0o022
    )  # NOSONAR(S2612) temporary read; the original mask is restored immediately.
    os.umask(mask)
    return mask


_UMASK = _read_umask()


def _open_staging(path: Path, *, truncate: bool = False) -> int:
    # Private while it is being written; _publish gives it its final mode.
    flags = os.O_WRONLY | os.O_CREAT
    if truncate:
        flags |= os.O_TRUNC
    return os.open(path, flags, 0o600)


def _publish(fd: int, staged: Path, destination: Path) -> None:
    """fsync, set the final mode, and atomically replace ``destination``.

    An overwrite keeps the existing file's mode; a new file gets what a plain
    ``open()`` would: ``0o666`` minus the process umask.
    """
    try:
        os.fsync(fd)
        try:
            mode = stat.S_IMODE(os.stat(destination).st_mode)
        except OSError:
            mode = 0o666 & ~_UMASK
        os.fchmod(fd, mode)
    finally:
        os.close(fd)
    staged.replace(destination)


def _pwrite_all(fd: int, data: memoryview, offset: int) -> None:
    view = data
    while view:
        written = os.pwrite(fd, view, offset)
        if written <= 0:
            raise OSError("short write")
        offset += written
        view = view[written:]


class LocalFileSink:
    """Staged writes to a local destination, published atomically.

    ``os.pwrite`` is offset-addressed, so parallel chunk writers never contend
    and never need a shared cursor. The staging file sits beside the
    destination so the publish is a same-filesystem ``os.replace``.
    """

    def __init__(self, staged: Path, destination: Path) -> None:
        self._staged = staged
        self._destination = destination
        self._fd: int | None = None
        self._open_lock = asyncio.Lock()
        self._closed = False

    async def _descriptor(self) -> int:
        if self._fd is not None:
            return self._fd
        async with self._open_lock:
            if self._fd is None:
                try:
                    self._fd = await anyio.to_thread.run_sync(
                        _open_staging, self._staged
                    )
                except OSError as exc:
                    raise _filesystem_http_error(exc, "Upload failed") from exc
        return self._fd

    async def write_at(self, offset: int, data: bytes) -> None:
        if self._closed:
            raise OSError("upload sink is closed")
        fd = await self._descriptor()
        try:
            await anyio.to_thread.run_sync(_pwrite_all, fd, memoryview(data), offset)
        except OSError as exc:
            raise _filesystem_http_error(exc, "Upload failed") from exc

    def _take_descriptor(self) -> int | None:
        fd, self._fd = self._fd, None
        self._closed = True
        return fd

    async def finalize(self) -> None:
        fd = self._take_descriptor()
        try:
            if fd is None:
                # A resumed or empty upload may already have a staging file. Never
                # truncate it: the bytes it holds are the reason the session resumed.
                fd = await anyio.to_thread.run_sync(_open_staging, self._staged)
            await anyio.to_thread.run_sync(
                _publish, fd, self._staged, self._destination
            )
        except OSError as exc:
            raise _filesystem_http_error(exc, "Upload failed") from exc

    async def abort(self) -> None:
        fd = self._take_descriptor()
        if fd is not None:
            try:
                await anyio.to_thread.run_sync(os.close, fd)
            except OSError:
                pass
        try:
            await anyio.to_thread.run_sync(self._staged.unlink)
        except FileNotFoundError:
            pass
        except OSError:
            logger.warning("could not remove staging file %s", self._staged)


def build_upload_store(settings: Settings) -> UploadStore:
    """Session table sized from application settings."""
    return UploadStore(
        state_dir=settings.upload_state_dir,
        ttl_seconds=settings.session_ttl_seconds,
        max_request_bytes=settings.max_chunk_bytes,
        max_session_bytes=settings.max_upload_bytes,
        concurrency=settings.upload_concurrency,
        storage_root=settings.root_dir,
    )


def create_upload_router(settings: Settings, store: UploadStore) -> APIRouter:
    """Engine routes wired to xwing's authorisation, policy and audit."""

    async def authorize(request: Request, action: str) -> AuthContext:
        user = get_user(request, settings)
        require_perm(user, action or "write", settings)
        return AuthContext(user=user)

    async def open_target(
        request: Request, body: dict[str, Any]
    ) -> UploadTarget | dict[str, Any]:
        raw_name = body.get("filename", "upload")
        if not isinstance(raw_name, str):
            raise HTTPException(status_code=400, detail="Invalid filename")
        # Strip path components: only the bare filename is accepted.
        filename = Path(raw_name).name
        if not filename or filename in (".", "..") or "\x00" in filename:
            raise HTTPException(status_code=400, detail="Invalid filename")
        if is_ignored_system_file(filename):
            return {"ignored": True}
        if filename == ".env" or filename.startswith(".env."):
            raise HTTPException(
                status_code=400, detail="Uploading .env files is not allowed"
            )

        try:
            size = int(body.get("size", 0))
        except (TypeError, ValueError, OverflowError):
            # OverflowError: JSON ``Infinity`` / ``1e999`` parse to float inf.
            raise HTTPException(
                status_code=400, detail="size must be an integer"
            ) from None

        raw_dir = body.get("dir", "")
        if not isinstance(raw_dir, str):
            raise HTTPException(status_code=400, detail="dir must be a string")
        try:
            dest_dir = safe_path(settings.root_dir, unquote(raw_dir))
        except PermissionError:
            raise HTTPException(
                status_code=403, detail="Forbidden destination"
            ) from None
        # InvalidPath (NUL byte) becomes a 400 in the app's exception handler.
        if settings.is_internal_path(dest_dir) or settings.is_internal_path(
            dest_dir / filename
        ):
            raise HTTPException(
                status_code=404, detail="Destination directory not found"
            )
        try:
            dest_stat = dest_dir.stat()
        except FileNotFoundError:
            raise HTTPException(
                status_code=404, detail="Destination directory not found"
            )
        except OSError as exc:
            raise _filesystem_http_error(
                exc, "Could not open the destination folder"
            ) from exc
        if not stat.S_ISDIR(dest_stat.st_mode):
            raise HTTPException(
                status_code=404, detail="Destination directory not found"
            )
        if (dest_dir / filename).is_dir():
            raise HTTPException(
                status_code=409, detail="A folder with that name exists"
            )

        return UploadTarget(
            session_id=str(body["session_id"]),
            user=None,
            directory=str(dest_dir),
            filename=filename,
            size=size,
            staged_path=dest_dir / staging_name(filename, str(body["session_id"])),
            upload_key=str(body.get("upload_key", "")),
            fingerprint=dict(body.get("fingerprint") or {}),
            extra={"dest_dir": str(dest_dir)},
        )

    async def open_sink(target: UploadTarget) -> UploadSink:
        dest_dir = Path(target.directory)
        destination = dest_dir / target.filename
        if not is_within_root(settings.root_dir, destination):
            raise HTTPException(status_code=403, detail="Forbidden destination")
        staged = target.staged_path or dest_dir / staging_name(
            target.filename, target.session_id
        )
        if not is_within_root(settings.root_dir, staged):
            raise HTTPException(status_code=403, detail="Forbidden staging path")
        return LocalFileSink(staged, destination)

    async def on_complete(session, destination: str) -> None:
        # Audit paths are root-relative with a leading slash, matching the
        # WebDAV PUT path so both upload routes are greppable the same way.
        relative = Path(session.target.directory, destination).relative_to(
            settings.root_dir
        )
        await _record_upload_audit(
            settings=settings,
            user=session.user or "anonymous",
            path="/" + relative.as_posix(),
            total_bytes=session.ranges.total(),
        )

    return create_engine_router(
        store=store,
        authorize=authorize,
        open_target=open_target,
        open_sink=open_sink,
        on_complete=on_complete,
    )


def create_upload_diagnostics_router(settings: Settings) -> APIRouter:
    """Receive bounded browser upload reports and expose them to administrators."""
    router = APIRouter(prefix="/_upload")
    reports: deque[dict[str, Any]] = deque(maxlen=50)
    allowed = (
        "event",
        "upload_id",
        "filename",
        "size",
        "chunk_bytes",
        "concurrency",
        "transport",
        "protocol",
        "status",
        "code",
        "message",
        "attempts",
        "retries",
        "elapsed_ms",
    )

    @router.post("/diagnostics")
    async def record_diagnostics(request: Request) -> JSONResponse:
        user = get_user(request, settings)
        require_perm(user, "write", settings)
        raw_length = request.headers.get("content-length")
        if raw_length is not None:
            try:
                if int(raw_length) > 16 * 1024:
                    raise HTTPException(
                        status_code=413, detail="Diagnostic report is too large"
                    )
            except ValueError:
                raise HTTPException(
                    status_code=400, detail="Invalid Content-Length"
                ) from None
        try:
            payload = await request.json()
        except Exception:
            raise HTTPException(status_code=400, detail="Invalid JSON") from None
        if not isinstance(payload, dict):
            raise HTTPException(status_code=400, detail="JSON body must be an object")

        report: dict[str, Any] = {
            key: payload.get(key)
            for key in allowed
            if isinstance(payload.get(key), (str, int, float, bool, type(None)))
        }
        for key, value in list(report.items()):
            if isinstance(value, str):
                report[key] = value[:512]
        report["user"] = user
        report["user_agent"] = request.headers.get("user-agent", "")[:512]
        report["received_at"] = time.time()
        reports.append(report)
        logger.info(
            "upload diagnostics %s", json.dumps(report, ensure_ascii=False)[:4000]
        )
        return JSONResponse({"ok": True})

    @router.get("/diagnostics")
    async def list_diagnostics(request: Request) -> JSONResponse:
        user = get_user(request, settings)
        if not settings.is_admin_user(user):
            raise HTTPException(status_code=403, detail="Administrator access required")
        return JSONResponse({"reports": list(reports)})

    return router


async def _record_upload_audit(
    *,
    settings: Settings,
    user: str,
    path: str,
    total_bytes: int,
) -> None:
    started = time.monotonic()
    details = json.dumps({"bytes": total_bytes}, ensure_ascii=False)
    logger.info(
        "file operation user=%s operation=upload path=%s status=204 details=%s",
        user,
        path,
        details,
    )
    if not settings.audit_db or user == "anonymous":
        return
    try:
        await audit_store.record_event_async(
            db_path=settings.audit_db,
            username=user,
            method="upload",
            path=path,
            details=details,
            status_code=204,
            duration_ms=round((time.monotonic() - started) * 1000, 2),
        )
    except Exception:
        logger.exception("Failed to record upload audit event")


async def cleanup_stale_sessions(store: UploadStore) -> None:
    """Background task: abort and forget sessions that outlived their TTL."""
    while True:
        await asyncio.sleep(300)
        try:
            reclaimed = await store.sweep()
            if reclaimed:
                logger.info("reclaimed %s stale upload sessions", reclaimed)
        except Exception:
            logger.exception("upload session sweep failed")
