package io.github.wishledger.wishledger

import android.content.ClipData
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.provider.OpenableColumns
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileNotFoundException
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.UUID

/**
 * 应用的表单要一张照片时，相机 app 把拍的写在这里。相机由它自己开，我们不用要权限；它只写得进我们先建好的那一个。
 * 读出来就删掉，之后只在内存里等页面来取。
 */
class Photos : Lent() {
    override val type = "image/jpeg"

    override fun find(u: Uri) = file(context!!, u.pathSegments.singleOrNull().orEmpty())?.takeIf { it.isFile }
        ?: throw FileNotFoundException()

    override fun openFile(u: Uri, mode: String): ParcelFileDescriptor =
        ParcelFileDescriptor.open(find(u), ParcelFileDescriptor.parseMode(mode))

    companion object {
        private val NAME = Regex("[0-9a-f-]{36}\\.jpg")
        /** 相机往里写的时候会把我们重新启动，那时不能删它正在写的。 */
        private const val KEEP = 3600 * 1000L
        private const val BOTH = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION

        private fun folder(c: Context) = File(c.cacheDir, "photo")
        private fun file(c: Context, name: String) = if (NAME.matches(name)) File(folder(c), name) else null
        private fun at(c: Context, name: String) =
            Uri.Builder().scheme(ContentResolver.SCHEME_CONTENT).authority("${c.packageName}.photo").appendPath(name).build()

        /** 先建好一个空的，返回它的名字。 */
        fun make(c: Context): String {
            val name = "${UUID.randomUUID()}.jpg"
            folder(c).mkdirs()
            check(File(folder(c), name).createNewFile())
            return name
        }

        /** 请相机 app 拍到那一个里。 */
        fun camera(c: Context, name: String) = Intent(MediaStore.ACTION_IMAGE_CAPTURE)
            .putExtra(MediaStore.EXTRA_OUTPUT, at(c, name)).addFlags(BOTH)
            .apply { clipData = ClipData.newRawUri(null, at(c, name)) }

        /** 拍好的内容，读完就删；没有拍、相机没有写就是 `null`。不要在主线程上。 */
        fun take(c: Context, name: String, shot: Boolean): JSONObject? = try {
            val now = LocalDateTime.now().format(DateTimeFormatter.ofPattern("yyyyMMdd_HHmmss"))
            if (!shot || file(c, name)?.let { it.length() > 0 } != true) null
            else Pictures.offer(c.contentResolver, at(c, name), "IMG_$now.jpg")
        } finally {
            drop(c, name)
        }

        fun drop(c: Context, name: String) {
            c.revokeUriPermission(at(c, name), BOTH)
            file(c, name)?.delete()
        }

        /** 删掉没有来得及删的。`all`：界面是新开的，没有正在拍的。 */
        fun clean(c: Context, all: Boolean) {
            val old = System.currentTimeMillis() - KEEP
            folder(c).listFiles()?.filter { all || it.lastModified() < old }?.forEach { it.delete() }
        }
    }
}

/** 读一张照片给页面。核心认得的原样交；别的（如 HEIC）、太大的换成小一点的 JPEG。 */
object Pictures {
    /** 和核心的一样（picture/mod.rs）：再大它不读。 */
    private const val MOST = 20 shl 20
    private const val PIXELS = 64_000_000L
    /** 换的时候长边留多少像素：核心给应用看时还会再缩。 */
    private const val LONG = 4096

    /** 读好了放在 [Held]，返回叫页面怎么取。不要在主线程上。 */
    fun offer(files: ContentResolver, u: Uri, name: String = Received.name(files, u)): JSONObject {
        val all = files.openInputStream(u)?.use { it.readNBytes(MOST + 1) } ?: throw FileNotFoundException()
        val kind = kind(all)
        if (kind != null && all.size <= MOST && fits(all)) {
            return JSONObject().put("id", Held.put(kind, all)).put("name", name)
        }
        val small = ImageDecoder.decodeBitmap(ImageDecoder.createSource(files, u)) { d, info, _ ->
            d.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            val (w, h) = Pair(info.size.width, info.size.height)
            val by = LONG.toDouble() / maxOf(w, h)
            if (by < 1) d.setTargetSize(maxOf(1, (w * by).toInt()), maxOf(1, (h * by).toInt()))
        }
        val out = ByteArrayOutputStream()
        check(small.compress(Bitmap.CompressFormat.JPEG, 92, out))
        val called = name.substringBeforeLast('.').ifEmpty { "照片" }
        return JSONObject().put("id", Held.put("image/jpeg", out.toByteArray())).put("name", "$called.jpg")
    }

    /** 照内容认，不信别的 app 说的。 */
    private fun kind(b: ByteArray): String? {
        fun at(from: Int, s: String) = b.size >= from + s.length && s.indices.all { b[from + it] == s[it].code.toByte() }
        return when {
            at(0, "\u00ff\u00d8\u00ff") -> "image/jpeg"
            at(0, "\u0089PNG\r\n\u001a\n") -> "image/png"
            at(0, "GIF8") -> "image/gif"
            at(0, "RIFF") && at(8, "WEBP") -> "image/webp"
            else -> null
        }
    }

    private fun fits(b: ByteArray): Boolean {
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(b, 0, b.size, o)
        return o.outWidth > 0 && o.outWidth.toLong() * o.outHeight <= PIXELS
    }
}

/** 替页面拿着的一份内容，等它用 `/held/编号` 来取，只给一次；只留最后一份。不经消息通道：照片有好几 MB。 */
object Held {
    private class One(val id: String, val kind: String, val bytes: ByteArray)

    private var now: One? = null

    @Synchronized fun put(kind: String, bytes: ByteArray): String {
        val one = One(UUID.randomUUID().toString(), kind, bytes)
        now = one
        return one.id
    }

    @Synchronized fun take(id: String): Pair<String, ByteArray>? {
        val one = now?.takeIf { it.id == id } ?: return null
        now = null
        return one.kind to one.bytes
    }
}
