package com.kingbox.app;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.UriPermission;
import android.database.Cursor;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.webkit.MimeTypeMap;

import androidx.core.content.FileProvider;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/** The Android content resolver owns public downloads and user-selected trees. */
final class Storage {
    private final Context context;
    private final ContentResolver resolver;
    final File staging;

    Storage(Context context) throws IOException {
        this.context = context;
        resolver = context.getContentResolver();
        File base = context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
        if (base == null) base = new File(context.getFilesDir(), "public");
        staging = new File(base, "KingBox").getCanonicalFile();
        if (!staging.isDirectory() && !staging.mkdirs()) throw new IOException("无法创建下载目录");
    }

    Object destination() throws Exception {
        if (Build.VERSION.SDK_INT < 29) return JSONObject.NULL;
        return new JSONObject().put("kind", "downloads").put("label", "内部存储 / Download / KingBox");
    }

    private static String mime(File file) {
        String name = file.getName();
        String ext = name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
        if ("m4a".equals(ext)) return "audio/mp4";
        String result = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        if (result != null) return result;
        if ("lrc".equals(ext)) return "text/plain";
        if ("flac".equals(ext)) return "audio/flac";
        return "application/octet-stream";
    }

    private boolean hasGrant(Uri tree) {
        for (UriPermission grant : resolver.getPersistedUriPermissions()) {
            Uri saved = grant.getUri();
            if (grant.isWritePermission() && grant.isReadPermission() &&
                    DocumentsContract.isTreeUri(saved) && saved.getAuthority() != null &&
                    saved.getAuthority().equals(tree.getAuthority()) &&
                    DocumentsContract.getTreeDocumentId(saved).equals(DocumentsContract.getTreeDocumentId(tree))) {
                return true;
            }
        }
        return false;
    }

    JSONObject treeInfo(Uri tree) throws Exception {
        if (!"content".equals(tree.getScheme()) || !DocumentsContract.isTreeUri(tree) || !hasGrant(tree))
            throw new IOException("文件夹授权已失效，请重新选择");
        Uri dir = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree));
        String[] cols = {DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_FLAGS};
        try (Cursor c = resolver.query(dir, cols, null, null, null)) {
            if (c == null || !c.moveToFirst() ||
                    (c.getInt(1) & DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE) == 0)
                throw new IOException("所选目录无法创建新文件");
            return new JSONObject().put("label", c.getString(0));
        }
    }

    private Uri create(File input, JSONObject target) throws Exception {
        String type = mime(input);
        if ("tree".equals(target.getString("kind"))) {
            Uri tree = Uri.parse(target.getString("uri"));
            treeInfo(tree);
            Uri dir = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree));
            return DocumentsContract.createDocument(resolver, dir, type, input.getName());
        }
        if (Build.VERSION.SDK_INT < 29 || !"downloads".equals(target.getString("kind")))
            throw new IOException("无法使用此保存位置");
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, input.getName());
        values.put(MediaStore.MediaColumns.MIME_TYPE, type);
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/KingBox/");
        values.put(MediaStore.MediaColumns.IS_PENDING, 1);
        return resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
    }

    private long size(Uri file) throws IOException {
        try (ParcelFileDescriptor fd = resolver.openFileDescriptor(file, "r")) {
            if (fd == null) throw new IOException("系统未能打开写入结果");
            long bytes = fd.getStatSize();
            if (bytes >= 0) return bytes;
        }
        try (InputStream stream = resolver.openInputStream(file)) {
            if (stream == null) throw new IOException("文件不可读");
            long total = 0;
            byte[] buf = new byte[128 * 1024];
            int n;
            while ((n = stream.read(buf)) != -1) total += n;
            return total;
        }
    }

    JSONObject publish(JSONObject args) throws Exception {
        File input = new File(args.getString("path")).getCanonicalFile();
        long expected = args.getLong("bytes");
        if (!staging.equals(input.getParentFile()) || !input.isFile() || expected <= 0 || input.length() != expected)
            throw new IOException("系统导出文件无效");
        JSONObject target = args.getJSONObject("destination");
        Uri uri = create(input, target);
        if (uri == null) throw new IOException("系统无法在选择的位置创建文件");
        try {
            long copied = 0;
            try (InputStream in = new FileInputStream(input);
                 OutputStream out = resolver.openOutputStream(uri, "w")) {
                if (out == null) throw new IOException("系统无法写入");
                byte[] buffer = new byte[128 * 1024];
                int n;
                while ((n = in.read(buffer)) != -1) {
                    out.write(buffer, 0, n);
                    copied += n;
                }
                out.flush();
            }
            if (copied != expected || size(uri) != expected) throw new IOException("写入长度不符");
            if (Build.VERSION.SDK_INT >= 29 && "downloads".equals(target.getString("kind"))) {
                ContentValues available = new ContentValues();
                available.put(MediaStore.MediaColumns.IS_PENDING, 0);
                if (resolver.update(uri, available, null, null) != 1) throw new IOException("文件未发布");
            }
            return new JSONObject().put("uri", uri.toString()).put("bytes", copied);
        } catch (Exception failure) {
            try {
                erase(uri);
            } catch (Exception cleanup) {
                failure.addSuppressed(cleanup);
            }
            throw failure;
        }
    }

    private void erase(Uri uri) throws Exception {
        if (DocumentsContract.isTreeUri(uri) && hasGrant(uri)) {
            if (!DocumentsContract.deleteDocument(resolver, uri)) throw new IOException("系统拒绝删除此文档");
        } else if ("media".equals(uri.getAuthority()) && uri.getPathSegments().contains("downloads")) {
            if (resolver.delete(uri, null, null) != 1) throw new IOException("文件未删除");
        } else throw new SecurityException("文件不属于已授权的目标目录");
    }

    void delete(JSONObject args) throws Exception {
        Uri uri = Uri.parse(args.getString("uri"));
        if (!"content".equals(uri.getScheme())) throw new SecurityException("文件标识无效");
        long expected = args.optLong("bytes", -1);
        try {
            if (expected >= 0 && size(uri) != expected) throw new IOException("文件已经变化，未删除");
        } catch (FileNotFoundException e) {
            if (expected >= 0) throw new IOException("文件已移走或无权访问，可以仅移除任务", e);
            return;
        }
        erase(uri);
    }

    // Only handle receipts from the app's own two export paths. A content URI
    // can outlive both the file and the grant. Never open or read file contents
    // while painting the list. MediaStore allows one scoped query per volume.
    JSONObject locations(JSONArray uris) throws JSONException {
        JSONObject states = new JSONObject();
        Map<Uri, Map<String,String>> byVolume = new LinkedHashMap<>();
        for (int i = 0; i < uris.length(); ++i) {
            String ref = uris.getString(i);
            Uri uri = Uri.parse(ref);
            List<String> parts = uri.getPathSegments();
            if (!"content".equals(uri.getScheme())) {
                states.put(ref, "unknown");
            } else if (Build.VERSION.SDK_INT >= 29 && "media".equals(uri.getAuthority())
                    && parts.size() == 3 && "downloads".equals(parts.get(1))
                    && parts.get(2).matches("[0-9]+") && parts.get(0).matches("[a-zA-Z0-9_-]+")) {
                Uri base = MediaStore.Downloads.getContentUri(parts.get(0));
                byVolume.computeIfAbsent(base, url -> new LinkedHashMap<>()).put(parts.get(2), ref);
            } else {
                states.put(ref, documentLocation(uri));
            }
        }
        for (Map.Entry<Uri, Map<String,String>> group : byVolume.entrySet()) {
            if (Build.VERSION.SDK_INT >= 29) checkDownloads(group.getKey(), group.getValue(), states);
        }
        return states;
    }

    @androidx.annotation.RequiresApi(29)
    private void checkDownloads(Uri base, Map<String,String> refs, JSONObject states) throws JSONException {
        String[] ids = refs.keySet().toArray(new String[0]);
        String where = MediaStore.MediaColumns._ID + " IN (" +
                String.join(",", Collections.nCopies(ids.length, "?")) + ")";
        String[] cols = {MediaStore.MediaColumns._ID, MediaStore.MediaColumns.RELATIVE_PATH};
        String absent = "unknown";
        try (Cursor c = resolver.query(base, cols, where, ids, null)) {
            if (c != null) {
                while (c.moveToNext()) {
                    String ref = refs.get(c.getString(0));
                    if (ref != null) {
                        String path = c.getString(1);
                        boolean moved = path != null && !(Environment.DIRECTORY_DOWNLOADS + "/KingBox/").equals(path);
                        states.put(ref, moved ? "moved" : "present");
                    }
                }
                absent = "missing";
            }
        } catch (SecurityException denied) {
            absent = "access";
        } catch (RuntimeException unavailable) {
            android.util.Log.w("KingBox", "Downloads query " + unavailable.getClass().getSimpleName());
        }
        for (String ref : refs.values()) if (!states.has(ref)) states.put(ref, absent);
    }

    private String documentLocation(Uri uri) {
        try {
            if (!DocumentsContract.isTreeUri(uri) || !hasGrant(uri)) return "access";
            if (!DocumentsContract.isDocumentUri(context, uri)) return "unknown";
            String[] cols = { DocumentsContract.Document.COLUMN_DOCUMENT_ID };
            try (Cursor c = resolver.query(uri, cols, null, null, null)) {
                if (c == null) return "unknown";
                return c.moveToFirst() ? "present" : "missing";
            }
        } catch (SecurityException denied) {
            return "access";
        } catch (RuntimeException unavailable) {
            android.util.Log.w("KingBox", "Document query " + unavailable.getClass().getSimpleName());
            return "unknown";
        }
    }

    Uri forViewing(String ref) throws Exception {
        if (ref.startsWith("content://")) {
            Uri uri = Uri.parse(ref);
            if (!("media".equals(uri.getAuthority()) && uri.getPathSegments().contains("downloads"))
                    && !(DocumentsContract.isTreeUri(uri) && hasGrant(uri)))
                throw new SecurityException("此文件的授权已失效");
            try (ParcelFileDescriptor fd = resolver.openFileDescriptor(uri, "r")) {
                if (fd == null) throw new FileNotFoundException("文件已移走");
            }
            return uri;
        }
        File f = new File(ref).getCanonicalFile();
        if (!f.isFile()) throw new FileNotFoundException("文件已移走");
        return FileProvider.getUriForFile(context, context.getPackageName() + ".fileprovider", f);
    }

    void scan(String path) {
        MediaScannerConnection.scanFile(context, new String[]{path}, null, null);
    }
}
