package io.github.wishledger.wishledger

import android.content.ClipData
import android.content.ContentProvider
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException
import java.nio.ByteBuffer
import java.util.UUID

/** 借给别的 app 的文件：只有交给它的那一个，问得到的只有名字和大小。 */
abstract class Lent : ContentProvider() {
    protected abstract val type: String
    /** 地址说的是哪一个；只认自己起的样子，出不了自己的文件夹。 */
    protected abstract fun find(u: Uri): File

    override fun onCreate() = true

    override fun query(u: Uri, want: Array<out String>?, s: String?, a: Array<out String>?, o: String?): Cursor {
        val f = find(u)
        val columns = (want ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE))
        return MatrixCursor(columns, 1).apply {
            addRow(columns.map {
                when (it) {
                    OpenableColumns.DISPLAY_NAME -> f.name
                    OpenableColumns.SIZE -> f.length()
                    else -> null
                }
            })
        }
    }

    override fun getType(u: Uri) = type
    override fun insert(u: Uri, v: ContentValues?): Uri? = throw UnsupportedOperationException()
    override fun delete(u: Uri, s: String?, a: Array<out String>?) = throw UnsupportedOperationException()
    override fun update(u: Uri, v: ContentValues?, s: String?, a: Array<out String>?) = throw UnsupportedOperationException()
}

/** 分享出去的应用文件。别的 app 只读得到用户在分享面板里交给它的那一个。 */
class SharedFiles : Lent() {
    override val type = TYPE

    /** 地址是 /随机的编号/文件名。 */
    override fun find(u: Uri): File {
        val parts = u.pathSegments
        if (parts.size != 2 || !ID.matches(parts[0]) || !NAME.matches(parts[1])) throw FileNotFoundException()
        return File(File(folder(context!!), parts[0]), parts[1])
    }

    override fun openFile(u: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") throw FileNotFoundException("只能读")
        return ParcelFileDescriptor.open(find(u), ParcelFileDescriptor.MODE_READ_ONLY)
    }

    companion object {
        /** 系统不认识这种扩展名，说成别的类型有的 app 会改名字。 */
        private const val TYPE = "application/octet-stream"
        private val ID = Regex("[0-9a-f-]{36}")
        private val NAME = Regex("[a-z0-9-]{1,100}\\.wishledger")
        /** 对方可能过一会儿才来读。 */
        private const val KEEP = 24 * 3600 * 1000L

        private fun folder(c: Context) = File(c.cacheDir, "shared")

        /** 删掉旧的。 */
        fun clean(c: Context) {
            val old = System.currentTimeMillis() - KEEP
            folder(c).listFiles()?.filter { it.lastModified() < old }?.forEach { it.deleteRecursively() }
        }

        /** 写成一个文件，返回打开系统分享面板的请求。不要在主线程上。 */
        fun offer(c: Context, name: String, text: String): Intent {
            require(NAME.matches(name)) { "文件名不对" }
            clean(c)
            val id = UUID.randomUUID().toString()
            val dir = File(folder(c), id)
            check(dir.mkdirs())
            File(dir, name).writeText(text)
            val at = Uri.Builder().scheme(ContentResolver.SCHEME_CONTENT).authority(authority(c)).appendPath(id).appendPath(name).build()
            val send = Intent(Intent.ACTION_SEND).setType(TYPE).putExtra(Intent.EXTRA_STREAM, at)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            send.clipData = ClipData.newRawUri(name, at)
            return Intent.createChooser(send, null)
        }

        private fun authority(c: Context) = "${c.packageName}.shared"
    }
}

/**
 * 别的 app 交来的：一个应用文件，或分享给应用收的文字、网址、图片。
 * 这里只读出来，由页面先显示里面有什么、让用户选交给谁；页面还没好、核心还没启动时先留着。
 */
object Received {
    /** 再大的在页面里选文件打开：整个要经消息通道，手机内存少。 */
    private const val MAX = 8 shl 20
    /** 分享来的文字：最多收多少字，写在文件里的最大多少。放进表单时页面还会再截短（give.js）。 */
    private const val WORDS = 200_000
    private const val TEXT_FILE = 1 shl 20
    /** 只留最后一个。只在主线程上用。 */
    private var now: JSONObject? = null
    private var turn = 0

    /** 这个请求交来了东西，就返回怎么读它。 */
    fun of(c: Context, i: Intent): ((ContentResolver) -> JSONObject)? {
        // 从最近任务里再打开时，系统会把原来的请求又给一遍
        if (i.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return null
        // 对方放进来的东西可能拆不开
        return runCatching {
            when (i.action) {
                Intent.ACTION_VIEW -> file(c, i.data)?.let { u -> { files -> app(files, u) } }
                Intent.ACTION_SEND -> sent(i, file(c, i.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)))
                else -> null
            }
        }.getOrNull()
    }

    /** 只认内容地址：`file:` 会借我们的权限去读别的 app 自己读不到的。也不认我们自己借出去的。 */
    private fun file(c: Context, u: Uri?) =
        u?.takeIf { it.scheme == ContentResolver.SCHEME_CONTENT && !it.authority.orEmpty().substringAfterLast('@').startsWith("${c.packageName}.") }

    private fun sent(i: Intent, u: Uri?): ((ContentResolver) -> JSONObject)? {
        val image = i.type.orEmpty().startsWith("image/")
        if (u != null && !image && i.type != "text/plain") return { app(it, u) }
        val text = i.getCharSequenceExtra(Intent.EXTRA_TEXT)?.take(WORDS)?.toString().orEmpty()
        val title = (i.getCharSequenceExtra(Intent.EXTRA_SUBJECT) ?: i.getCharSequenceExtra(Intent.EXTRA_TITLE))?.take(1000)?.toString().orEmpty()
        if (u == null) return if (text.isBlank() && title.isBlank()) null else { _ -> shared { put("text", text).put("title", title) } }
        return { files ->
            val name = name(files, u)
            // 有的 app 把应用文件说成文字
            if (!image && name.endsWith(".wishledger")) app(files, u)
            else shared {
                put("title", title).put("text", text)
                if (!image) put("text", words(files, u)).put("title", title.ifBlank { name })
                else Pictures.offer(files, u, name).let { put("id", it.get("id")).put("name", it.get("name")) }
            }
        }
    }

    /** 给应用收的，页面见 give.js。 */
    private fun shared(fill: JSONObject.() -> Unit): JSONObject {
        val got = JSONObject()
        val bad = runCatching { got.fill() }.exceptionOrNull() ?: return JSONObject().put("shared", got)
        return JSONObject().put("shared", JSONObject().put("error", if (bad is Bad) bad.message else "读不了分享来的内容"))
    }

    private fun words(files: ContentResolver, u: Uri): String {
        val all = files.openInputStream(u)?.use { it.readNBytes(TEXT_FILE + 1) } ?: throw FileNotFoundException()
        if (all.size > TEXT_FILE) throw Bad("文字文件超过 ${TEXT_FILE shr 20} MB，太大了")
        return runCatching { utf8(all) }.getOrElse { throw Bad("这个文件不是 UTF-8 的文字，认不出来") }.take(WORDS)
    }

    private fun app(files: ContentResolver, u: Uri): JSONObject {
        val got = JSONObject().put("name", name(files, u))
        runCatching { text(files, u) }.onSuccess { got.put("text", it) }.onFailure { got.put("error", said(it)) }
        return got
    }

    /** 读好了就在主线程上调用 `done`。对方可能一直不答，所以每次另开一个线程。 */
    fun read(c: Context, how: (ContentResolver) -> JSONObject, done: () -> Unit) {
        val files = c.applicationContext.contentResolver
        val main = c.mainExecutor
        turn += 1
        val mine = turn
        Thread {
            val got = how(files)
            main.execute {
                if (mine == turn) {
                    now = got
                    done()
                }
            }
        }.start()
    }

    fun take(): JSONObject {
        val got = now ?: JSONObject()
        now = null
        return got
    }

    private class Bad(m: String) : Exception(m)

    private fun said(e: Throwable) = when (e) {
        is Bad -> e.message!!
        is CharacterCodingException -> "这不是应用文件"
        else -> "读不了这个文件"
    }

    fun name(files: ContentResolver, u: Uri): String {
        val said = runCatching {
            files.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
        }.getOrNull()
        return (said ?: u.lastPathSegment ?: "文件").take(200)
    }

    private fun text(files: ContentResolver, u: Uri): String {
        val all = files.openInputStream(u)?.use { it.readNBytes(MAX + 1) } ?: throw Bad("读不了这个文件")
        if (all.size > MAX) throw Bad("文件超过 ${MAX shr 20} MB。真的是应用文件的话，在“许愿”页最下面选它打开")
        return utf8(all)
    }

    /** 不是文字就出错，不换成别的字。 */
    private fun utf8(all: ByteArray) = Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(all)).toString()
}
