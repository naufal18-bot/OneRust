#include <gtk/gtk.h>
#include <webkit2/webkit2.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    GtkWidget *window;
    const char *redirect_prefix;
    char *captured_url;
    int done;
} AuthState;

static int has_auth_code(const char *uri, const char *prefix) {
    if (!uri || !prefix) return 0;
    size_t plen = strlen(prefix);
    if (strncmp(uri, prefix, plen) != 0) return 0;
    return (strstr(uri, "?code=") != NULL || strstr(uri, "&code=") != NULL);
}

static void finish_with_uri(AuthState *st, const char *uri) {
    if (st->done || !uri) return;
    st->done = 1;
    st->captured_url = g_strdup(uri);
    if (st->window) {
        gtk_widget_destroy(st->window);
        st->window = NULL;
    }
    gtk_main_quit();
}

static gboolean on_decide_policy(
    WebKitWebView *web_view,
    WebKitPolicyDecision *decision,
    WebKitPolicyDecisionType decision_type,
    gpointer user_data
) {
    (void)web_view;
    AuthState *st = (AuthState *)user_data;
    if (decision_type == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
        WebKitNavigationPolicyDecision *nav = WEBKIT_NAVIGATION_POLICY_DECISION(decision);
        WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(nav);
        WebKitURIRequest *req = webkit_navigation_action_get_request(action);
        const char *uri = webkit_uri_request_get_uri(req);
        if (has_auth_code(uri, st->redirect_prefix)) {
            webkit_policy_decision_ignore(decision);
            finish_with_uri(st, uri);
            return TRUE;
        }
    } else if (decision_type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *resp = WEBKIT_RESPONSE_POLICY_DECISION(decision);
        WebKitURIRequest *req = webkit_response_policy_decision_get_request(resp);
        const char *uri = webkit_uri_request_get_uri(req);
        if (has_auth_code(uri, st->redirect_prefix)) {
            webkit_policy_decision_ignore(decision);
            finish_with_uri(st, uri);
            return TRUE;
        }
    }
    return FALSE;
}

static void on_load_changed(
    WebKitWebView *web_view,
    WebKitLoadEvent load_event,
    gpointer user_data
) {
    AuthState *st = (AuthState *)user_data;
    if (load_event == WEBKIT_LOAD_REDIRECTED ||
        load_event == WEBKIT_LOAD_STARTED ||
        load_event == WEBKIT_LOAD_COMMITTED) {
        const char *uri = webkit_web_view_get_uri(web_view);
        if (has_auth_code(uri, st->redirect_prefix)) {
            finish_with_uri(st, uri);
        }
    }
}

static gboolean on_tls_error(
    WebKitWebView *web_view,
    gchar *failing_uri,
    GTlsCertificate *certificate,
    GTlsCertificateFlags errors,
    gpointer user_data
) {
    (void)user_data;
    if (errors == G_TLS_CERTIFICATE_GENERIC_ERROR &&
        failing_uri &&
        strstr(failing_uri, "account.live.com") != NULL) {
        WebKitWebContext *ctx = webkit_web_view_get_context(web_view);
        webkit_web_context_allow_tls_certificate_for_host(ctx, certificate, "account.live.com");
        webkit_web_context_allow_tls_certificate_for_host(ctx, certificate, "acctcdn.msauth.net");
        webkit_web_context_allow_tls_certificate_for_host(ctx, certificate, "acctcdn.msftauth.net");
        webkit_web_view_load_uri(web_view, failing_uri);
        return TRUE;
    }
    return FALSE;
}

static void on_window_destroy(GtkWidget *widget, gpointer user_data) {
    (void)widget;
    AuthState *st = (AuthState *)user_data;
    if (!st->done) {
        st->window = NULL;
        gtk_main_quit();
    }
}

/// Opens an ephemeral WebKit2GTK login popup and intercepts `redirect_prefix`
/// containing `?code=` before page scripts can strip it.
/// Returns a newly allocated `g_malloc` string (caller must free with `onerust_free_str`)
/// or NULL if the user closed the window before completing login.
char *onerust_webview_auth(const char *auth_url, const char *redirect_prefix, const char *title) {
    if (!gtk_init_check(NULL, NULL)) {
        return NULL;
    }

    AuthState st;
    st.window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    st.redirect_prefix = redirect_prefix;
    st.captured_url = NULL;
    st.done = 0;

    gtk_window_set_title(GTK_WINDOW(st.window), title ? title : "OneRust Sign In");
    gtk_window_set_default_size(GTK_WINDOW(st.window), 520, 680);
    gtk_window_set_position(GTK_WINDOW(st.window), GTK_WIN_POS_CENTER);

    WebKitWebContext *ctx = webkit_web_context_new_ephemeral();
    GtkWidget *webview = webkit_web_view_new_with_context(ctx);
    g_object_unref(ctx);

    gtk_container_add(GTK_CONTAINER(st.window), webview);

    g_signal_connect(webview, "decide-policy", G_CALLBACK(on_decide_policy), &st);
    g_signal_connect(webview, "load-changed", G_CALLBACK(on_load_changed), &st);
    g_signal_connect(webview, "load-failed-with-tls-errors", G_CALLBACK(on_tls_error), &st);
    g_signal_connect(st.window, "destroy", G_CALLBACK(on_window_destroy), &st);

    webkit_web_view_load_uri(WEBKIT_WEB_VIEW(webview), auth_url);
    gtk_widget_show_all(st.window);

    gtk_main();
    return st.captured_url;
}

void onerust_free_str(char *ptr) {
    if (ptr) {
        g_free(ptr);
    }
}
