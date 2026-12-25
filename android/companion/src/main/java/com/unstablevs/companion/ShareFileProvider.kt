package com.unstablevs.companion

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import java.io.File
import java.util.Locale

/**
 * Serves files transferred from Windows Explorer (drag-and-drop) and Windows clipboard images
 * to Android apps via content://com.unstablevs.companion.fileprovider/shared/<name> URIs
 * without requiring external androidx dependencies.
 */
class ShareFileProvider : ContentProvider() {

    companion object {
        const val AUTHORITY = "com.unstablevs.companion.fileprovider"

        fun uriForFileName(fileName: String): Uri =
            Uri.Builder()
                .scheme("content")
                .authority(AUTHORITY)
                .appendPath("shared")
                .appendPath(fileName)
                .build()

        fun mimeTypeForName(fileName: String): String {
            val dot = fileName.lastIndexOf('.')
            val ext = if (dot >= 0 && dot + 1 < fileName.length) {
                fileName.substring(dot + 1).lowercase(Locale.ROOT)
            } else {
                ""
            }
            return when (ext) {
                "jpg", "jpeg" -> "image/jpeg"
                "png" -> "image/png"
                "webp" -> "image/webp"
                "gif" -> "image/gif"
                "bmp" -> "image/bmp"
                "heic", "heif" -> "image/heic"
                "svg" -> "image/svg+xml"
                "mp4", "m4v" -> "video/mp4"
                "mkv" -> "video/x-matroska"
                "webm" -> "video/webm"
                "mov" -> "video/quicktime"
                "avi" -> "video/x-msvideo"
                "mp3" -> "audio/mpeg"
                "m4a" -> "audio/mp4"
                "ogg", "opus" -> "audio/ogg"
                "wav" -> "audio/wav"
                "flac" -> "audio/flac"
                "pdf" -> "application/pdf"
                "txt", "log", "md" -> "text/plain"
                "csv" -> "text/csv"
                "json" -> "application/json"
                "html", "htm" -> "text/html"
                "zip" -> "application/zip"
                "7z" -> "application/x-7z-compressed"
                "rar" -> "application/vnd.rar"
                "apk" -> "application/vnd.android.package-archive"
                "doc" -> "application/msword"
                "docx" -> "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                "xls" -> "application/vnd.ms-excel"
                "xlsx" -> "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
                "ppt" -> "application/vnd.ms-powerpoint"
                "pptx" -> "application/vnd.openxmlformats-officedocument.presentationml.presentation"
                else -> {
                    if (ext.isNotEmpty()) {
                        MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
                            ?: "application/octet-stream"
                    } else {
                        "application/octet-stream"
                    }
                }
            }
        }
    }

    override fun onCreate(): Boolean {
        context?.getExternalFilesDir("shared")?.mkdirs()
        return true
    }

    private fun resolveFile(uri: Uri): File? {
        val rawName = uri.lastPathSegment ?: return null
        if (rawName.isEmpty() || rawName.contains('/') || rawName.contains('\\') || rawName == "." || rawName == "..") {
            return null
        }
        val ctx = context ?: return null
        val roots = listOfNotNull(
            ctx.getExternalFilesDir("shared"),
            File(ctx.filesDir, "shared"),
        )
        for (root in roots) {
            val canonicalRoot = root.canonicalFile
            val target = File(canonicalRoot, rawName).canonicalFile
            if (target.parentFile == canonicalRoot && target.exists() && target.isFile) {
                return target
            }
        }
        return null
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?
    ): Cursor? {
        val file = resolveFile(uri) ?: return null
        val cols = if (projection.isNullOrEmpty()) {
            arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        } else {
            projection
        }
        val cursor = MatrixCursor(cols, 1)
        val row = Array<Any?>(cols.size) { idx ->
            when (cols[idx]) {
                OpenableColumns.DISPLAY_NAME -> file.name
                OpenableColumns.SIZE -> file.length()
                "mime_type" -> mimeTypeForName(file.name)
                else -> null
            }
        }
        cursor.addRow(row)
        return cursor
    }

    override fun getType(uri: Uri): String {
        val file = resolveFile(uri)
        return mimeTypeForName(file?.name ?: uri.lastPathSegment.orEmpty())
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?
    ): Int = 0

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor? {
        val target = resolveFile(uri) ?: return null
        return ParcelFileDescriptor.open(target, ParcelFileDescriptor.MODE_READ_ONLY)
    }
}
