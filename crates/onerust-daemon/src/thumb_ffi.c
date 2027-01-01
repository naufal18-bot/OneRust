#include <gdk-pixbuf/gdk-pixbuf.h>
#include <glib.h>
#include <glib/gstdio.h>
#include <string.h>

static int write_scaled_png(
    GdkPixbuf *src,
    int max_dim,
    const char *uri,
    const char *mtime_str,
    const char *size_str,
    const char *out_path
) {
    if (!src || !out_path || !*out_path) {
        return -1;
    }

    int w = gdk_pixbuf_get_width(src);
    int h = gdk_pixbuf_get_height(src);
    if (w <= 0 || h <= 0) {
        return -1;
    }

    GdkPixbuf *target = src;
    gboolean unref_target = FALSE;
    if (w > max_dim || h > max_dim) {
        int nw, nh;
        if (w >= h) {
            nw = max_dim;
            nh = (int)((double)h * (double)max_dim / (double)w + 0.5);
            if (nh < 1) nh = 1;
        } else {
            nh = max_dim;
            nw = (int)((double)w * (double)max_dim / (double)h + 0.5);
            if (nw < 1) nw = 1;
        }
        GdkPixbuf *scaled = gdk_pixbuf_scale_simple(src, nw, nh, GDK_INTERP_BILINEAR);
        if (scaled) {
            target = scaled;
            unref_target = TRUE;
        }
    }

    const gchar *keys[] = {
        "tEXt::Thumb::URI",
        "tEXt::Thumb::MTime",
        "tEXt::Thumb::Size",
        "tEXt::Software",
        NULL
    };
    const gchar *vals[] = {
        uri ? uri : "",
        mtime_str ? mtime_str : "0",
        size_str ? size_str : "0",
        "onerust",
        NULL
    };

    gchar *buf = NULL;
    gsize buf_len = 0;
    GError *err = NULL;
    gboolean ok = gdk_pixbuf_save_to_bufferv(
        target,
        &buf,
        &buf_len,
        "png",
        (gchar **)keys,
        (gchar **)vals,
        &err
    );
    if (err) {
        g_error_free(err);
        err = NULL;
    }
    if (unref_target) {
        g_object_unref(target);
    }
    if (!ok || !buf || buf_len == 0) {
        g_free(buf);
        return -2;
    }

    gchar *dir = g_path_get_dirname(out_path);
    if (dir) {
        g_mkdir_with_parents(dir, 0700);
        g_free(dir);
    }

    gchar *tmp_path = g_strdup_printf("%s.tmp.%lu", out_path, (unsigned long)g_get_monotonic_time());
    gboolean wrote = g_file_set_contents(tmp_path, buf, (gssize)buf_len, &err);
    if (err) {
        g_error_free(err);
        err = NULL;
    }
    g_free(buf);
    if (!wrote) {
        g_remove(tmp_path);
        g_free(tmp_path);
        return -3;
    }
    g_chmod(tmp_path, 0600);
    if (g_rename(tmp_path, out_path) != 0) {
        g_remove(tmp_path);
        g_free(tmp_path);
        return -4;
    }
    g_free(tmp_path);
    return 0;
}

int onerust_save_freedesktop_thumb(
    const unsigned char *raw,
    size_t len,
    const char *uri,
    const char *mtime_str,
    const char *size_str,
    const char *normal_out,
    const char *large_out
) {
    if (!raw || len == 0) {
        return -1;
    }

    GdkPixbufLoader *loader = gdk_pixbuf_loader_new();
    if (!loader) {
        return -1;
    }
    GError *err = NULL;
    if (!gdk_pixbuf_loader_write(loader, (const guchar *)raw, (gsize)len, &err)) {
        if (err) g_error_free(err);
        gdk_pixbuf_loader_close(loader, NULL);
        g_object_unref(loader);
        return -2;
    }
    if (!gdk_pixbuf_loader_close(loader, &err)) {
        if (err) g_error_free(err);
        g_object_unref(loader);
        return -2;
    }
    GdkPixbuf *pix = gdk_pixbuf_loader_get_pixbuf(loader);
    if (!pix) {
        g_object_unref(loader);
        return -2;
    }

    int rc1 = write_scaled_png(pix, 128, uri, mtime_str, size_str, normal_out);
    int rc2 = (large_out && *large_out)
        ? write_scaled_png(pix, 256, uri, mtime_str, size_str, large_out)
        : 0;

    g_object_unref(loader);
    return (rc1 == 0 && rc2 == 0) ? 0 : -3;
}

int onerust_md5_hex(const char *input, char *out_buf, size_t out_cap) {
    if (!input || !out_buf || out_cap < 33) {
        return -1;
    }
    gchar *hex = g_compute_checksum_for_string(G_CHECKSUM_MD5, input, -1);
    if (!hex) {
        return -1;
    }
    g_strlcpy(out_buf, hex, out_cap);
    g_free(hex);
    return 0;
}
