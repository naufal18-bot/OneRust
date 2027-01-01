#include <gtk/gtk.h>
#include <cairo.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

#ifdef GDK_WINDOWING_X11
#include <gdk/gdkx.h>
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#endif

typedef void (*onerust_ui_cb_t)(const char *action, const char *arg1, const char *arg2);

static onerust_ui_cb_t g_cb = NULL;
static GtkApplication *g_app = NULL;
static GtkWidget *g_window = NULL;
static GtkWidget *g_header = NULL;
static GtkWidget *g_about_btn = NULL;
static GtkWidget *g_main_stack = NULL;
static GtkWidget *g_logo_img = NULL;

/* Sidebar navigation buttons & labels */
static GtkWidget *g_nav_drives_btn = NULL;
static GtkWidget *g_nav_radar_btn = NULL;
static GtkWidget *g_nav_activity_btn = NULL;
static GtkWidget *g_nav_settings_btn = NULL;
static GtkWidget *g_nav_drives_lbl = NULL;
static GtkWidget *g_nav_radar_lbl = NULL;
static GtkWidget *g_nav_activity_lbl = NULL;
static GtkWidget *g_nav_settings_lbl = NULL;
static GtkWidget *g_add_cta = NULL;

/* Precision telemetry instrument footer */
static GtkWidget *g_telemetry_ring = NULL;
static GtkWidget *g_ring_title_lbl = NULL;
static GtkWidget *g_ring_value_lbl = NULL;
static GtkWidget *g_ring_sub_lbl = NULL;
static GtkWidget *g_summary_label = NULL;
static GtkWidget *g_rail_cache_label = NULL;

/* Drives page */
static GtkWidget *g_d_head = NULL;
static GtkWidget *g_d_sub = NULL;
static GtkWidget *g_listbox = NULL;
static GtkWidget *g_empty_box = NULL;
static GtkWidget *g_empty_title = NULL;
static GtkWidget *g_empty_desc = NULL;
static GtkWidget *g_empty_cta = NULL;
static GtkWidget *g_scroll_box = NULL;

/* Radar On-Demand page */
static GtkWidget *g_r_head = NULL;
static GtkWidget *g_r_sub = NULL;
static GtkWidget *g_radar_search = NULL;
static GtkWidget *g_flt_all = NULL;
static GtkWidget *g_flt_pinned = NULL;
static GtkWidget *g_flt_cached = NULL;
static GtkWidget *g_flt_cloud = NULL;
static GtkWidget *g_radar_kpi_lbl = NULL;
static GtkWidget *g_free_cache_btn = NULL;
static GtkWidget *g_radar_listbox = NULL;
static GtkWidget *g_radar_scroll_box = NULL;
static GtkWidget *g_radar_empty_box = NULL;
static GtkWidget *g_radar_empty_title = NULL;
static GtkWidget *g_radar_empty_desc = NULL;
static GtkWidget *g_radar_clear_btn = NULL;

/* Activity page */
static GtkWidget *g_e_head = NULL;
static GtkWidget *g_e_sub = NULL;
static GtkWidget *g_event_listbox = NULL;
static GtkWidget *g_event_empty_box = NULL;
static GtkWidget *g_ev_empty_title = NULL;
static GtkWidget *g_ev_empty_desc = NULL;
static GtkWidget *g_event_scroll_box = NULL;

/* Settings page */
static GtkWidget *g_s_head = NULL;
static GtkWidget *g_s_sub = NULL;
static GtkWidget *g_lbl_lang = NULL;
static GtkWidget *g_lbl_cache = NULL;
static GtkWidget *g_lbl_size = NULL;
static GtkWidget *g_lbl_log = NULL;
static GtkWidget *g_set_lang_combo = NULL;
static GtkWidget *g_set_log_combo = NULL;
static GtkWidget *g_set_cache_spin = NULL;
static GtkWidget *g_set_cache_btn = NULL;
static GtkWidget *g_set_notif_chk = NULL;
static GtkWidget *g_set_saved_badge = NULL;
static GtkWidget *g_save_btn = NULL;

static gboolean g_start_hidden = FALSE;
static gboolean g_syncing_ui = FALSE;
static gboolean g_settings_dirty = FALSE;
static gboolean g_settings_initialized = FALSE;

static char g_cache_dir[1024] = {0};
static char g_selected_cache[1024] = {0};
static char g_log_level[32] = "info";
static char g_language[16] = "en";
static guint64 g_cache_max_gb = 10;
static guint64 g_cloud_total_bytes = 0;
static guint64 g_local_cached_bytes = 0;
static guint64 g_saved_bytes = 0;
static guint64 g_total_files = 0;
static guint64 g_cached_files = 0;
static guint64 g_pinned_files = 0;
static guint64 g_cloud_only_files = 0;
static char g_saved_human[128] = "0 B";
static char g_local_cloud_human[192] = "0 B / 0 B";
static char g_icon_path[1024] = {0};
static gboolean g_systemd_ready = FALSE;
static gboolean g_notifications_enabled = TRUE;

static char g_radar_filter[16] = "all";
static char g_radar_query[256] = {0};
static GPtrArray *g_radar_cache = NULL;
static GPtrArray *g_rows_cache = NULL;
static GPtrArray *g_events_cache = NULL;

static gboolean is_en(void) {
    return g_strcmp0(g_language, "en") == 0;
}

static const char *GLASS_CSS =
    "window.glass-shell {"
    "  background-color: rgba(11, 14, 21, 0.86);"
    "  color: #f8fafc;"
    "  font-family: 'Inter', 'Noto Sans', sans-serif;"
    "  font-size: 13px;"
    "}"
    "headerbar.glass-header {"
    "  background: rgba(13, 17, 26, 0.72);"
    "  border-bottom: 1px solid rgba(255, 255, 255, 0.09);"
    "  box-shadow: none;"
    "  padding: 6px 14px;"
    "  color: #f8fafc;"
    "}"
    "headerbar.glass-header button {"
    "  background-color: rgba(255, 255, 255, 0.06);"
    "  border: 1px solid rgba(255, 255, 255, 0.14);"
    "  border-radius: 8px;"
    "  color: #e2e8f0;"
    "  padding: 5px 10px;"
    "  transition: background-color 150ms ease-out, border-color 150ms ease-out, color 150ms ease-out;"
    "}"
    "headerbar.glass-header button:hover {"
    "  background-color: rgba(251, 146, 60, 0.16);"
    "  border-color: rgba(251, 146, 60, 0.45);"
    "  color: #fff7ed;"
    "}"
    "headerbar.glass-header button:focus {"
    "  border-color: #fb923c;"
    "  box-shadow: 0 0 0 2px rgba(251, 146, 60, 0.28);"
    "}"
    ".glass-sidebar {"
    "  background: rgba(11, 14, 21, 0.74);"
    "  border-right: 1px solid rgba(255, 255, 255, 0.09);"
    "  padding: 18px 14px;"
    "}"
    ".brand-title {"
    "  font-size: 16px;"
    "  font-weight: 800;"
    "  color: #f8fafc;"
    "  letter-spacing: 0.6px;"
    "}"
    ".version-pill {"
    "  background: rgba(234, 88, 12, 0.20);"
    "  border: 1px solid rgba(251, 146, 60, 0.45);"
    "  border-radius: 999px;"
    "  color: #fed7aa;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "  padding: 1px 8px;"
    "  font-feature-settings: \"tnum\";"
    "}"
    ".cta-primary {"
    "  background-image: linear-gradient(180deg, #ea580c 0%, #c2410c 100%);"
    "  color: #ffffff;"
    "  font-size: 13px;"
    "  font-weight: 700;"
    "  border: 1px solid rgba(253, 186, 116, 0.36);"
    "  border-radius: 8px;"
    "  padding: 9px 14px;"
    "  transition: background-color 150ms ease-out, border-color 150ms ease-out;"
    "}"
    ".cta-primary:hover {"
    "  background-image: linear-gradient(180deg, #f97316 0%, #ea580c 100%);"
    "  border-color: rgba(254, 215, 170, 0.55);"
    "}"
    ".cta-primary:active {"
    "  background-image: linear-gradient(180deg, #c2410c 0%, #9a3412 100%);"
    "}"
    ".cta-primary:focus {"
    "  border-color: #fed7aa;"
    "  box-shadow: 0 0 0 2px rgba(251, 146, 60, 0.32);"
    "}"
    ".cta-primary:disabled {"
    "  background-image: none;"
    "  background-color: rgba(234, 88, 12, 0.25);"
    "  border-color: rgba(255, 255, 255, 0.08);"
    "  color: rgba(248, 250, 252, 0.45);"
    "}"
    ".nav-pill {"
    "  background-color: transparent;"
    "  border: 1px solid transparent;"
    "  border-radius: 8px;"
    "  padding: 9px 12px;"
    "  color: #cbd5e1;"
    "  font-size: 13px;"
    "  font-weight: 600;"
    "  transition: background-color 150ms ease-out, border-color 150ms ease-out, color 150ms ease-out;"
    "}"
    ".nav-pill:hover {"
    "  background-color: rgba(255, 255, 255, 0.06);"
    "  color: #f8fafc;"
    "}"
    ".nav-pill:focus {"
    "  border-color: #fb923c;"
    "  box-shadow: 0 0 0 2px rgba(251, 146, 60, 0.28);"
    "}"
    ".nav-pill-active {"
    "  background-color: rgba(234, 88, 12, 0.16);"
    "  border: 1px solid rgba(251, 146, 60, 0.45);"
    "  color: #fff7ed;"
    "}"
    ".rail-instrument {"
    "  border-top: 1px solid rgba(255, 255, 255, 0.09);"
    "  padding-top: 14px;"
    "  margin-top: 4px;"
    "}"
    ".telemetry-title {"
    "  font-size: 12px;"
    "  color: #f8fafc;"
    "  font-weight: 700;"
    "}"
    ".telemetry-value {"
    "  font-size: 13px;"
    "  color: #fdba74;"
    "  font-weight: 700;"
    "  font-feature-settings: \"tnum\";"
    "}"
    ".telemetry-sub {"
    "  font-size: 11.5px;"
    "  color: #cbd5e1;"
    "  font-feature-settings: \"tnum\";"
    "}"
    ".workspace-area {"
    "  background: transparent;"
    "  padding: 20px 24px;"
    "}"
    ".page-heading {"
    "  font-size: 18px;"
    "  font-weight: 800;"
    "  color: #f8fafc;"
    "}"
    ".page-subheading {"
    "  font-size: 12.5px;"
    "  color: #cbd5e1;"
    "}"
    ".kpi-strip {"
    "  background: rgba(255, 255, 255, 0.04);"
    "  border-top: 1px solid rgba(255, 255, 255, 0.09);"
    "  border-bottom: 1px solid rgba(255, 255, 255, 0.09);"
    "  border-radius: 8px;"
    "  padding: 9px 12px;"
    "}"
    "list.glass-list {"
    "  background: transparent;"
    "}"
    "list.glass-list row,"
    "list.glass-list row:hover,"
    "list.glass-list row:focus,"
    "list.glass-list row:selected {"
    "  background: transparent;"
    "  outline: none;"
    "  padding: 0;"
    "  margin: 0 0 8px 0;"
    "}"
    ".glass-card {"
    "  background-color: rgba(255, 255, 255, 0.048);"
    "  border: 1px solid rgba(255, 255, 255, 0.11);"
    "  border-radius: 12px;"
    "  padding: 13px 16px;"
    "  transition: background-color 150ms ease-out, border-color 150ms ease-out;"
    "}"
    ".glass-card:hover {"
    "  background-color: rgba(255, 255, 255, 0.075);"
    "  border-color: rgba(251, 146, 60, 0.38);"
    "}"
    ".empty-state {"
    "  background-color: rgba(255, 255, 255, 0.03);"
    "  border: 1px dashed rgba(255, 255, 255, 0.14);"
    "  border-radius: 12px;"
    "  padding: 28px 32px;"
    "}"
    ".row-title {"
    "  font-size: 14px;"
    "  font-weight: 700;"
    "  color: #f8fafc;"
    "}"
    ".row-account {"
    "  font-size: 12px;"
    "  font-weight: 600;"
    "  color: #fdba74;"
    "}"
    ".row-meta {"
    "  font-size: 12px;"
    "  color: #cbd5e1;"
    "  font-feature-settings: \"tnum\";"
    "}"
    ".status-pill-active {"
    "  background: rgba(16, 185, 129, 0.18);"
    "  border: 1px solid rgba(16, 185, 129, 0.48);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #6ee7b7;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".status-pill-syncing {"
    "  background: rgba(14, 165, 233, 0.18);"
    "  border: 1px solid rgba(56, 189, 248, 0.48);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #7dd3fc;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".status-pill-offline {"
    "  background: rgba(148, 163, 184, 0.16);"
    "  border: 1px solid rgba(148, 163, 184, 0.36);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #e2e8f0;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".status-pill-error {"
    "  background: rgba(239, 68, 68, 0.20);"
    "  border: 1px solid rgba(248, 113, 113, 0.55);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #fecaca;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".chip-cloud {"
    "  background: rgba(56, 189, 248, 0.16);"
    "  border: 1px solid rgba(56, 189, 248, 0.42);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #bae6fd;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".chip-cached {"
    "  background: rgba(16, 185, 129, 0.18);"
    "  border: 1px solid rgba(16, 185, 129, 0.48);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #a7f3d0;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".chip-pinned {"
    "  background: rgba(234, 88, 12, 0.22);"
    "  border: 1px solid rgba(251, 146, 60, 0.55);"
    "  border-radius: 999px;"
    "  padding: 2px 9px;"
    "  color: #fed7aa;"
    "  font-size: 11px;"
    "  font-weight: 700;"
    "}"
    ".glass-btn {"
    "  background-color: rgba(255, 255, 255, 0.065);"
    "  border: 1px solid rgba(255, 255, 255, 0.15);"
    "  border-radius: 8px;"
    "  color: #f8fafc;"
    "  font-size: 12.5px;"
    "  padding: 6px 12px;"
    "  font-weight: 600;"
    "  transition: background-color 150ms ease-out, border-color 150ms ease-out;"
    "}"
    ".glass-btn:hover {"
    "  background-color: rgba(251, 146, 60, 0.16);"
    "  border-color: rgba(251, 146, 60, 0.45);"
    "}"
    ".glass-btn:active {"
    "  background-color: rgba(234, 88, 12, 0.26);"
    "}"
    ".glass-btn:focus {"
    "  border-color: #fb923c;"
    "  box-shadow: 0 0 0 2px rgba(251, 146, 60, 0.28);"
    "}"
    ".glass-btn:disabled {"
    "  background-color: rgba(255, 255, 255, 0.025);"
    "  border-color: rgba(255, 255, 255, 0.07);"
    "  color: rgba(248, 250, 252, 0.38);"
    "}"
    ".filter-pill {"
    "  background-color: rgba(255, 255, 255, 0.05);"
    "  border: 1px solid rgba(255, 255, 255, 0.12);"
    "  border-radius: 999px;"
    "  color: #cbd5e1;"
    "  font-size: 12px;"
    "  font-weight: 600;"
    "  padding: 4px 12px;"
    "  transition: background-color 150ms ease-out, border-color 150ms ease-out, color 150ms ease-out;"
    "}"
    ".filter-pill:hover {"
    "  background-color: rgba(255, 255, 255, 0.10);"
    "  color: #f8fafc;"
    "}"
    ".filter-pill-active {"
    "  background-color: rgba(234, 88, 12, 0.22);"
    "  border-color: rgba(251, 146, 60, 0.55);"
    "  color: #fff7ed;"
    "}"
    ".event-badge {"
    "  background: rgba(255, 255, 255, 0.08);"
    "  border: 1px solid rgba(255, 255, 255, 0.16);"
    "  border-radius: 8px;"
    "  color: #fed7aa;"
    "  font-weight: 700;"
    "  padding: 6px 10px;"
    "}"
    ".settings-card {"
    "  background: rgba(255, 255, 255, 0.045);"
    "  border: 1px solid rgba(255, 255, 255, 0.11);"
    "  border-radius: 12px;"
    "  padding: 18px;"
    "}"
    ".settings-label {"
    "  font-size: 13px;"
    "  font-weight: 600;"
    "  color: #f8fafc;"
    "}"
    ".settings-hint {"
    "  font-size: 12px;"
    "  color: #cbd5e1;"
    "}"
    "popover.glass-pop, dialog.glass-dialog {"
    "  background: rgba(15, 19, 29, 0.96);"
    "  border: 1px solid rgba(255, 255, 255, 0.14);"
    "  border-radius: 12px;"
    "  color: #f8fafc;"
    "}"
    "popover.glass-pop modelbutton {"
    "  border-radius: 8px;"
    "  padding: 6px 10px;"
    "  color: #f8fafc;"
    "}"
    "popover.glass-pop modelbutton:hover {"
    "  background: rgba(251, 146, 60, 0.16);"
    "}"
    "popover.glass-pop modelbutton.danger-item {"
    "  color: #fecaca;"
    "}"
    "popover.glass-pop modelbutton.danger-item:hover {"
    "  background: rgba(239, 68, 68, 0.20);"
    "}"
    "entry, spinbutton, combobox button {"
    "  background: rgba(15, 20, 30, 0.85);"
    "  border: 1px solid rgba(255, 255, 255, 0.18);"
    "  border-radius: 8px;"
    "  color: #f8fafc;"
    "  padding: 5px 10px;"
    "}"
    "entry:focus, spinbutton:focus, combobox button:focus {"
    "  border-color: #fb923c;"
    "  box-shadow: 0 0 0 2px rgba(251, 146, 60, 0.28);"
    "}"
    "spinbutton button {"
    "  background: rgba(255, 255, 255, 0.06);"
    "  border: none;"
    "  color: #f8fafc;"
    "}"
    "spinbutton button:hover {"
    "  background: rgba(251, 146, 60, 0.22);"
    "}"
    "menu {"
    "  background: #111622;"
    "  border: 1px solid rgba(255, 255, 255, 0.15);"
    "  color: #f8fafc;"
    "}"
    "menuitem {"
    "  padding: 6px 12px;"
    "  color: #f8fafc;"
    "}"
    "menuitem:hover {"
    "  background: rgba(234, 88, 12, 0.24);"
    "}"
    "checkbutton {"
    "  color: #f8fafc;"
    "}"
    "checkbutton:disabled {"
    "  color: rgba(248, 250, 252, 0.45);"
    "}"
    "checkbutton check {"
    "  background: rgba(15, 20, 30, 0.85);"
    "  border: 1px solid rgba(255, 255, 255, 0.28);"
    "  border-radius: 4px;"
    "  min-width: 16px;"
    "  min-height: 16px;"
    "}"
    "checkbutton check:checked {"
    "  background: #ea580c;"
    "  border-color: #fb923c;"
    "  color: #ffffff;"
    "}"
    "switch {"
    "  background: rgba(148, 163, 184, 0.28);"
    "  border: 1px solid rgba(255, 255, 255, 0.14);"
    "  border-radius: 999px;"
    "}"
    "switch:checked {"
    "  background: #ea580c;"
    "  border-color: rgba(253, 186, 116, 0.45);"
    "}"
    "switch slider {"
    "  background: #f8fafc;"
    "  border-radius: 999px;"
    "}"
    "scrollbar slider {"
    "  background: rgba(255, 255, 255, 0.18);"
    "  border-radius: 999px;"
    "  min-width: 6px;"
    "}"
    "scrollbar slider:hover {"
    "  background: rgba(251, 146, 60, 0.48);"
    "}"
    "separator {"
    "  background: rgba(255, 255, 255, 0.09);"
    "  min-height: 1px;"
    "}";

static void add_css_class(GtkWidget *w, const char *cls) {
    GtkStyleContext *ctx = gtk_widget_get_style_context(w);
    gtk_style_context_add_class(ctx, cls);
}

static void remove_css_class(GtkWidget *w, const char *cls) {
    GtkStyleContext *ctx = gtk_widget_get_style_context(w);
    gtk_style_context_remove_class(ctx, cls);
}

static void dispatch_cb(const char *action, const char *arg1, const char *arg2) {
    if (g_cb) {
        g_cb(action, arg1 ? arg1 : "", arg2 ? arg2 : "");
    }
}

static char *dup_cstr(const char *s) {
    return g_strdup(s ? s : "");
}

static void free_closure_str(gpointer data, GClosure *closure) {
    (void)closure;
    g_free(data);
}

typedef struct {
    char *mountpoint;
    char *display_mountpoint;
    char *drive_name;
    char *account;
    char *status_kind;
    char *status_label;
    char *detail_label;
    gboolean active;
    gboolean autostart;
} DriveRowData;

typedef struct {
    char *mountpoint;
    char *badge;
    char *title;
    char *subtitle;
} EventRowData;

typedef struct {
    char *full_path;
    char *name;
    char *relative_path;
    char *size_label;
    char *state;
    gboolean pinned;
} RadarRowData;

static void free_row_data(gpointer p) {
    DriveRowData *d = (DriveRowData *)p;
    if (!d) return;
    g_free(d->mountpoint);
    g_free(d->display_mountpoint);
    g_free(d->drive_name);
    g_free(d->account);
    g_free(d->status_kind);
    g_free(d->status_label);
    g_free(d->detail_label);
    g_free(d);
}

static void free_event_row_data(gpointer p) {
    EventRowData *e = (EventRowData *)p;
    if (!e) return;
    g_free(e->mountpoint);
    g_free(e->badge);
    g_free(e->title);
    g_free(e->subtitle);
    g_free(e);
}

static void free_radar_row_data(gpointer p) {
    RadarRowData *r = (RadarRowData *)p;
    if (!r) return;
    g_free(r->full_path);
    g_free(r->name);
    g_free(r->relative_path);
    g_free(r->size_label);
    g_free(r->state);
    g_free(r);
}

static DriveRowData *clone_row_data(const DriveRowData *src) {
    DriveRowData *d = g_new0(DriveRowData, 1);
    d->mountpoint = dup_cstr(src->mountpoint);
    d->display_mountpoint = dup_cstr(src->display_mountpoint);
    d->drive_name = dup_cstr(src->drive_name);
    d->account = dup_cstr(src->account);
    d->status_kind = dup_cstr(src->status_kind);
    d->status_label = dup_cstr(src->status_label);
    d->detail_label = dup_cstr(src->detail_label);
    d->active = src->active;
    d->autostart = src->autostart;
    return d;
}

static EventRowData *clone_event_data(const EventRowData *src) {
    EventRowData *e = g_new0(EventRowData, 1);
    e->mountpoint = dup_cstr(src->mountpoint);
    e->badge = dup_cstr(src->badge);
    e->title = dup_cstr(src->title);
    e->subtitle = dup_cstr(src->subtitle);
    return e;
}

static RadarRowData *clone_radar_data(const RadarRowData *src) {
    RadarRowData *r = g_new0(RadarRowData, 1);
    r->full_path = dup_cstr(src->full_path);
    r->name = dup_cstr(src->name);
    r->relative_path = dup_cstr(src->relative_path);
    r->size_label = dup_cstr(src->size_label);
    r->state = dup_cstr(src->state);
    r->pinned = src->pinned;
    return r;
}

/* Enable real KWin frosted glass blur on KDE X11. */
static void on_window_realize(GtkWidget *widget, gpointer user_data) {
    (void)user_data;
#ifdef GDK_WINDOWING_X11
    GdkWindow *gdk_win = gtk_widget_get_window(widget);
    if (gdk_win && GDK_IS_X11_WINDOW(gdk_win)) {
        Display *dpy = GDK_WINDOW_XDISPLAY(gdk_win);
        Window xid = GDK_WINDOW_XID(gdk_win);
        Atom blur_atom = XInternAtom(dpy, "_KDE_NET_WM_BLUR_BEHIND_REGION", False);
        if (blur_atom != None) {
            unsigned long zero = 0;
            XChangeProperty(
                dpy, xid, blur_atom, XA_CARDINAL, 32, PropModeReplace,
                (unsigned char *)&zero, 1
            );
        }
    }
#else
    (void)widget;
#endif
}

/* Frosted obsidian glass backdrop with subtle warm Rust-copper bloom and 1px specular bevel. */
static gboolean on_window_draw(GtkWidget *widget, cairo_t *cr, gpointer user_data) {
    (void)user_data;
    int w = gtk_widget_get_allocated_width(widget);
    int h = gtk_widget_get_allocated_height(widget);

    cairo_save(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_rgba(cr, 0.043, 0.051, 0.071, 0.86);
    cairo_paint(cr);

    cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
    cairo_pattern_t *bloom = cairo_pattern_create_radial(
        w * 0.12, h * 0.08, 12.0,
        w * 0.12, h * 0.08, w * 0.58
    );
    cairo_pattern_add_color_stop_rgba(bloom, 0.0, 0.918, 0.345, 0.047, 0.11);
    cairo_pattern_add_color_stop_rgba(bloom, 1.0, 0.918, 0.345, 0.047, 0.0);
    cairo_set_source(cr, bloom);
    cairo_paint(cr);
    cairo_pattern_destroy(bloom);

    cairo_pattern_t *depth = cairo_pattern_create_radial(
        w * 0.88, h * 0.90, 10.0,
        w * 0.88, h * 0.90, w * 0.52
    );
    cairo_pattern_add_color_stop_rgba(depth, 0.0, 0.18, 0.22, 0.31, 0.10);
    cairo_pattern_add_color_stop_rgba(depth, 1.0, 0.18, 0.22, 0.31, 0.0);
    cairo_set_source(cr, depth);
    cairo_paint(cr);
    cairo_pattern_destroy(depth);

    /* Subtle 1px frosted glass specular edge bevel */
    cairo_pattern_t *bevel = cairo_pattern_create_linear(0.0, 0.0, 0.0, (double)h);
    cairo_pattern_add_color_stop_rgba(bevel, 0.0, 1.0, 1.0, 1.0, 0.12);
    cairo_pattern_add_color_stop_rgba(bevel, 1.0, 1.0, 1.0, 1.0, 0.03);
    cairo_set_source(cr, bevel);
    cairo_set_line_width(cr, 1.0);
    cairo_rectangle(cr, 0.5, 0.5, w - 1.0, h - 1.0);
    cairo_stroke(cr);
    cairo_pattern_destroy(bevel);
    cairo_restore(cr);

    return FALSE;
}

/* Crisp PangoCairo Telemetry Ring showing real disk saved ratio in Rust-copper hues. */
static gboolean on_telemetry_ring_draw(GtkWidget *widget, cairo_t *cr, gpointer user_data) {
    (void)user_data;
    int w = gtk_widget_get_allocated_width(widget);
    int h = gtk_widget_get_allocated_height(widget);
    double cx = w / 2.0;
    double cy = h / 2.0;
    double rad = (w < h ? w : h) / 2.0 - 4.5;
    if (rad < 4.0) return FALSE;

    double saved_ratio = 0.0;
    if (g_cloud_total_bytes > 0) {
        double local_ratio = (double)g_local_cached_bytes / (double)g_cloud_total_bytes;
        if (local_ratio > 1.0) local_ratio = 1.0;
        saved_ratio = 1.0 - local_ratio;
    }

    cairo_save(cr);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);

    /* Subtle glass track */
    cairo_set_line_width(cr, 5.0);
    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.10);
    cairo_arc(cr, cx, cy, rad, 0, 2.0 * M_PI);
    cairo_stroke(cr);

    if (saved_ratio > 0.005) {
        double start = -M_PI / 2.0;
        double end = start + (2.0 * M_PI * saved_ratio);
        cairo_pattern_t *arc_pat = cairo_pattern_create_linear(0, 0, w, h);
        cairo_pattern_add_color_stop_rgba(arc_pat, 0.0, 0.918, 0.345, 0.047, 1.0);
        cairo_pattern_add_color_stop_rgba(arc_pat, 1.0, 0.984, 0.573, 0.235, 1.0);
        cairo_set_source(cr, arc_pat);
        cairo_arc(cr, cx, cy, rad, start, end);
        cairo_stroke(cr);
        cairo_pattern_destroy(arc_pat);
    }

    char pct[16];
    if (g_cloud_total_bytes == 0) {
        snprintf(pct, sizeof(pct), "0%%");
    } else {
        snprintf(pct, sizeof(pct), "%d%%", (int)(saved_ratio * 100.0 + 0.5));
    }

    PangoLayout *layout = gtk_widget_create_pango_layout(widget, pct);
    PangoFontDescription *desc = pango_font_description_from_string("Inter Bold 9");
    pango_layout_set_font_description(layout, desc);
    int tw = 0, th = 0;
    pango_layout_get_pixel_size(layout, &tw, &th);
    cairo_set_source_rgba(cr, 0.973, 0.980, 0.988, 0.96);
    cairo_move_to(cr, cx - tw / 2.0, cy - th / 2.0);
    pango_cairo_show_layout(cr, layout);
    pango_font_description_free(desc);
    g_object_unref(layout);

    cairo_restore(cr);
    return FALSE;
}

static void switch_page(const char *page_name) {
    if (!g_main_stack) return;
    gtk_stack_set_visible_child_name(GTK_STACK(g_main_stack), page_name);

    GtkWidget *btns[] = {g_nav_drives_btn, g_nav_radar_btn, g_nav_activity_btn, g_nav_settings_btn};
    const char *names[] = {"drives", "radar", "activity", "settings"};
    for (int i = 0; i < 4; i++) {
        if (!btns[i]) continue;
        if (g_strcmp0(page_name, names[i]) == 0) {
            add_css_class(btns[i], "nav-pill-active");
        } else {
            remove_css_class(btns[i], "nav-pill-active");
        }
    }
}

static void clear_listbox(GtkWidget *lb) {
    if (!lb) return;
    GList *children = gtk_container_get_children(GTK_CONTAINER(lb));
    for (GList *iter = children; iter != NULL; iter = g_list_next(iter)) {
        gtk_widget_destroy(GTK_WIDGET(iter->data));
    }
    g_list_free(children);
}

static void update_radar_filter_pills(void) {
    GtkWidget *pills[] = {g_flt_all, g_flt_pinned, g_flt_cached, g_flt_cloud};
    const char *keys[] = {"all", "pinned", "cached", "cloud"};
    for (int i = 0; i < 4; i++) {
        if (!pills[i]) continue;
        if (g_strcmp0(g_radar_filter, keys[i]) == 0) {
            add_css_class(pills[i], "filter-pill-active");
        } else {
            remove_css_class(pills[i], "filter-pill-active");
        }
    }
}

static GtkWidget *build_radar_row(const RadarRowData *src);
static GtkWidget *build_drive_row(const DriveRowData *src);
static GtkWidget *build_event_row(const EventRowData *src);

static gboolean radar_item_matches(const RadarRowData *r) {
    if (g_strcmp0(g_radar_filter, "pinned") == 0) {
        if (!(r->pinned || g_strcmp0(r->state, "pinned") == 0)) return FALSE;
    } else if (g_strcmp0(g_radar_filter, "cached") == 0) {
        if (g_strcmp0(r->state, "cached") != 0) return FALSE;
    } else if (g_strcmp0(g_radar_filter, "cloud") == 0) {
        if (g_strcmp0(r->state, "cloud") != 0) return FALSE;
    }

    if (g_radar_query[0] != '\0') {
        char *q_l = g_ascii_strdown(g_radar_query, -1);
        char *n_l = g_ascii_strdown(r->name, -1);
        char *p_l = g_ascii_strdown(r->relative_path, -1);
        gboolean hit = (strstr(n_l, q_l) != NULL) || (strstr(p_l, q_l) != NULL);
        g_free(q_l);
        g_free(n_l);
        g_free(p_l);
        if (!hit) return FALSE;
    }
    return TRUE;
}

static void render_radar_list(void) {
    if (!g_radar_listbox) return;
    gboolean en = is_en();
    clear_listbox(g_radar_listbox);

    guint total_cached = g_radar_cache ? g_radar_cache->len : 0;
    guint matching = 0;
    guint shown = 0;
    const guint MAX_RENDER = 120;

    if (g_radar_cache) {
        for (guint i = 0; i < g_radar_cache->len; i++) {
            const RadarRowData *r = (const RadarRowData *)g_ptr_array_index(g_radar_cache, i);
            if (!radar_item_matches(r)) continue;
            matching++;
            if (shown < MAX_RENDER) {
                gtk_list_box_insert(GTK_LIST_BOX(g_radar_listbox), build_radar_row(r), -1);
                shown++;
            }
        }
    }

    if (g_radar_kpi_lbl) {
        char kpi[320];
        if (total_cached == 0) {
            snprintf(
                kpi, sizeof(kpi),
                en ? "0 indexed files" : "0 file terindeks"
            );
        } else {
            snprintf(
                kpi, sizeof(kpi),
                en ? "Showing %u of %u matched  •  Saved: %s  •  Pinned: %llu  •  Cached: %llu  •  Cloud: %llu"
                   : "Menampilkan %u dari %u cocok  •  Dihemat: %s  •  Tersemat: %llu  •  Lokal: %llu  •  Cloud: %llu",
                shown, matching, g_saved_human,
                (unsigned long long)g_pinned_files,
                (unsigned long long)g_cached_files,
                (unsigned long long)g_cloud_only_files
            );
        }
        gtk_label_set_text(GTK_LABEL(g_radar_kpi_lbl), kpi);
    }

    if (shown == 0) {
        gtk_widget_hide(g_radar_scroll_box);
        if (total_cached == 0) {
            gtk_label_set_text(
                GTK_LABEL(g_radar_empty_title),
                en ? "No Files Indexed Yet" : "Belum Ada File Terindeks"
            );
            gtk_label_set_text(
                GTK_LABEL(g_radar_empty_desc),
                en ? "Connect and start a drive to browse files and pin items offline."
                   : "Hubungkan dan aktifkan drive untuk melihat status file dan menyematkan offline."
            );
            if (g_radar_clear_btn) gtk_widget_hide(g_radar_clear_btn);
        } else {
            gtk_label_set_text(
                GTK_LABEL(g_radar_empty_title),
                en ? "No Matching Files" : "Tidak Ada File yang Cocok"
            );
            gtk_label_set_text(
                GTK_LABEL(g_radar_empty_desc),
                en ? "Adjust your search query or status filter to inspect other items."
                   : "Ubah kata kunci pencarian atau filter status untuk melihat file lainnya."
            );
            if (g_radar_clear_btn) gtk_widget_show(g_radar_clear_btn);
        }
        gtk_widget_show_all(g_radar_empty_box);
        if (total_cached == 0 && g_radar_clear_btn) gtk_widget_hide(g_radar_clear_btn);
    } else {
        gtk_widget_hide(g_radar_empty_box);
        gtk_widget_show_all(g_radar_scroll_box);
    }
}

static void render_cached_lists(void) {
    if (g_listbox && g_rows_cache) {
        clear_listbox(g_listbox);
        if (g_rows_cache->len == 0) {
            gtk_widget_hide(g_scroll_box);
            gtk_widget_show_all(g_empty_box);
        } else {
            gtk_widget_hide(g_empty_box);
            for (guint i = 0; i < g_rows_cache->len; i++) {
                const DriveRowData *d = (const DriveRowData *)g_ptr_array_index(g_rows_cache, i);
                gtk_list_box_insert(GTK_LIST_BOX(g_listbox), build_drive_row(d), -1);
            }
            gtk_widget_show_all(g_scroll_box);
        }
    }
    if (g_event_listbox && g_events_cache) {
        clear_listbox(g_event_listbox);
        if (g_events_cache->len == 0) {
            gtk_widget_hide(g_event_scroll_box);
            gtk_widget_show_all(g_event_empty_box);
        } else {
            gtk_widget_hide(g_event_empty_box);
            for (guint i = 0; i < g_events_cache->len; i++) {
                const EventRowData *ev = (const EventRowData *)g_ptr_array_index(g_events_cache, i);
                gtk_list_box_insert(GTK_LIST_BOX(g_event_listbox), build_event_row(ev), -1);
            }
            gtk_widget_show_all(g_event_scroll_box);
        }
    }
    render_radar_list();
}

static void apply_static_translations(void) {
    gboolean en = is_en();

    if (g_header) {
        gtk_header_bar_set_subtitle(GTK_HEADER_BAR(g_header), "OneDrive • Files On-Demand");
    }
    if (g_about_btn) {
        gtk_widget_set_tooltip_text(g_about_btn, en ? "About OneRust" : "Tentang OneRust");
    }
    if (g_add_cta) {
        gtk_button_set_label(GTK_BUTTON(g_add_cta), en ? "+ Connect Drive" : "+ Tambah Drive");
    }
    if (g_nav_drives_lbl) {
        gtk_label_set_text(GTK_LABEL(g_nav_drives_lbl), en ? "My Drives" : "Drive Saya");
    }
    if (g_nav_radar_lbl) {
        gtk_label_set_text(GTK_LABEL(g_nav_radar_lbl), en ? "On-Demand Radar" : "Radar On-Demand");
    }
    if (g_nav_activity_lbl) {
        gtk_label_set_text(GTK_LABEL(g_nav_activity_lbl), en ? "Live Activity" : "Aktivitas Live");
    }
    if (g_nav_settings_lbl) {
        gtk_label_set_text(GTK_LABEL(g_nav_settings_lbl), en ? "Settings" : "Pengaturan");
    }
    if (g_ring_title_lbl) {
        gtk_label_set_text(GTK_LABEL(g_ring_title_lbl), en ? "Disk Saved" : "Ruang Dihemat");
    }
    if (g_ring_value_lbl) {
        char val_txt[160];
        snprintf(val_txt, sizeof(val_txt), en ? "%s saved" : "%s dihemat", g_saved_human);
        gtk_label_set_text(GTK_LABEL(g_ring_value_lbl), val_txt);
    }
    if (g_ring_sub_lbl) {
        gtk_label_set_text(GTK_LABEL(g_ring_sub_lbl), g_local_cloud_human);
    }

    if (g_d_head) {
        gtk_label_set_text(GTK_LABEL(g_d_head), en ? "Connected Cloud Drives" : "Drive Terhubung");
    }
    if (g_d_sub) {
        gtk_label_set_text(
            GTK_LABEL(g_d_sub),
            en ? "Files appear instantly with lightweight thumbnails and only download when opened or pinned."
               : "File tampil dengan thumbnail ringan dan baru diunduh saat Anda buka atau sematkan."
        );
    }
    if (g_empty_title) {
        gtk_label_set_text(GTK_LABEL(g_empty_title), en ? "No Connected Drives" : "Belum Ada Drive Terhubung");
    }
    if (g_empty_desc) {
        gtk_label_set_text(
            GTK_LABEL(g_empty_desc),
            en ? "Select an empty folder to link a OneDrive account without filling your Linux root partition."
               : "Pilih folder kosong untuk menautkan akun OneDrive tanpa memenuhi partisi sistem Linux."
        );
    }
    if (g_empty_cta) {
        gtk_button_set_label(GTK_BUTTON(g_empty_cta), en ? "+ Connect First Drive" : "+ Hubungkan Akun Pertama");
    }

    if (g_r_head) {
        gtk_label_set_text(GTK_LABEL(g_r_head), en ? "On-Demand Radar & Cache" : "Radar On-Demand & Cache");
    }
    if (g_r_sub) {
        gtk_label_set_text(
            GTK_LABEL(g_r_sub),
            en ? "Search indexed files, pin important items offline, or reclaim local disk cache."
               : "Cari file terindeks, sematkan file penting offline, atau bebaskan ruang cache lokal."
        );
    }
    if (g_radar_search) {
        gtk_entry_set_placeholder_text(
            GTK_ENTRY(g_radar_search),
            en ? "Search files or folder paths..." : "Cari nama file atau path folder..."
        );
    }
    if (g_flt_all) gtk_button_set_label(GTK_BUTTON(g_flt_all), en ? "All" : "Semua");
    if (g_flt_pinned) gtk_button_set_label(GTK_BUTTON(g_flt_pinned), en ? "Pinned" : "Tersemat");
    if (g_flt_cached) gtk_button_set_label(GTK_BUTTON(g_flt_cached), en ? "Cached" : "Lokal");
    if (g_flt_cloud) gtk_button_set_label(GTK_BUTTON(g_flt_cloud), "Cloud");
    if (g_radar_clear_btn) {
        gtk_button_set_label(GTK_BUTTON(g_radar_clear_btn), en ? "Clear Filters" : "Reset Filter");
    }
    if (g_free_cache_btn) {
        guint64 unpinned_cached = (g_cached_files > g_pinned_files)
            ? (g_cached_files - g_pinned_files)
            : g_cached_files;
        gtk_button_set_label(
            GTK_BUTTON(g_free_cache_btn),
            en ? "Free Unpinned Cache" : "Kosongkan Cache Tak Disemat"
        );
        gtk_widget_set_sensitive(g_free_cache_btn, unpinned_cached > 0);
    }

    if (g_e_head) {
        gtk_label_set_text(GTK_LABEL(g_e_head), en ? "Live Sync Activity" : "Aktivitas Sinkronisasi Live");
    }
    if (g_e_sub) {
        gtk_label_set_text(
            GTK_LABEL(g_e_sub),
            en ? "Track newly arrived cloud files, on-demand downloads, and local uploads."
               : "Pantau file baru dari cloud, unduhan on-demand, serta unggahan lokal."
        );
    }
    if (g_ev_empty_title) {
        gtk_label_set_text(GTK_LABEL(g_ev_empty_title), en ? "No Recent Sync Activity" : "Belum Ada Aktivitas Sync");
    }
    if (g_ev_empty_desc) {
        gtk_label_set_text(
            GTK_LABEL(g_ev_empty_desc),
            en ? "Events appear automatically when you open a cloud file or remote changes arrive."
               : "Aktivitas muncul otomatis saat Anda membuka file cloud atau ada perubahan remote."
        );
    }

    if (g_s_head) {
        gtk_label_set_text(GTK_LABEL(g_s_head), en ? "Settings & Storage" : "Pengaturan & Penyimpanan");
    }
    if (g_s_sub) {
        gtk_label_set_text(
            GTK_LABEL(g_s_sub),
            en ? "Switch language or relocate the physical cache folder safely across disks."
               : "Ubah bahasa aplikasi atau pindahkan folder cache fisik ke disk tambahan dengan aman."
        );
    }
    if (g_lbl_lang) {
        gtk_label_set_text(GTK_LABEL(g_lbl_lang), en ? "Language:" : "Bahasa Tampilan:");
    }
    if (g_lbl_cache) {
        gtk_label_set_text(GTK_LABEL(g_lbl_cache), en ? "Cache Directory:" : "Lokasi Folder Cache:");
    }
    if (g_lbl_size) {
        gtk_label_set_text(GTK_LABEL(g_lbl_size), en ? "Max Cache Limit (GB):" : "Batas Cache Maksimal (GB):");
    }
    if (g_lbl_log) {
        gtk_label_set_text(GTK_LABEL(g_lbl_log), en ? "Log Level:" : "Level Log:");
    }
    if (g_set_notif_chk) {
        gtk_button_set_label(
            GTK_BUTTON(g_set_notif_chk),
            en ? "Show desktop notification when new cloud files arrive"
               : "Tampilkan notifikasi desktop saat file baru masuk ke cloud"
        );
    }
    if (g_save_btn) {
        gtk_button_set_label(GTK_BUTTON(g_save_btn), en ? "Save & Apply" : "Simpan & Terapkan");
    }
    if (g_set_saved_badge && !g_settings_dirty && !g_settings_initialized) {
        gtk_label_set_text(
            GTK_LABEL(g_set_saved_badge),
            en ? "Safe cross-disk cache relocation" : "Aman memindahkan cache lintas disk"
        );
    }
}

static void on_nav_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    switch_page((const char *)user_data);
}

static void on_add_account_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    (void)user_data;
    gboolean en = is_en();

    GtkWidget *dialog = gtk_file_chooser_dialog_new(
        en ? "Select or Create an Empty Folder for OneRust" : "Pilih atau Buat Folder Kosong untuk OneRust",
        GTK_WINDOW(g_window),
        GTK_FILE_CHOOSER_ACTION_CREATE_FOLDER,
        en ? "Cancel" : "Batal", GTK_RESPONSE_CANCEL,
        en ? "Connect Drive" : "Hubungkan Drive", GTK_RESPONSE_ACCEPT,
        NULL
    );
    const char *home = g_get_home_dir();
    if (home) {
        gtk_file_chooser_set_current_folder(GTK_FILE_CHOOSER(dialog), home);
    }

    if (gtk_dialog_run(GTK_DIALOG(dialog)) == GTK_RESPONSE_ACCEPT) {
        char *folder = gtk_file_chooser_get_filename(GTK_FILE_CHOOSER(dialog));
        gtk_widget_destroy(dialog);
        if (folder) {
            dispatch_cb("add_account", folder, "");
            g_free(folder);
        }
        return;
    }
    gtk_widget_destroy(dialog);
}

static gboolean on_switch_state_set(GtkSwitch *sw, gboolean state, gpointer user_data) {
    (void)sw;
    if (g_syncing_ui) return FALSE;
    const char *mnt = (const char *)user_data;
    dispatch_cb(state ? "start_mount" : "stop_mount", mnt, "");
    return FALSE;
}

static void on_open_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    dispatch_cb("open_mount", (const char *)user_data, "");
}

static void on_autostart_toggled(GtkToggleButton *btn, gpointer user_data) {
    if (g_syncing_ui) return;
    gboolean enabled = gtk_toggle_button_get_active(btn);
    dispatch_cb("set_autostart", (const char *)user_data, enabled ? "1" : "0");
}

static void on_reauth_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    dispatch_cb("reauth", (const char *)user_data, "");
}

static void on_radar_action_clicked(GtkButton *btn, const char *action, const char *full_path) {
    gtk_widget_set_sensitive(GTK_WIDGET(btn), FALSE);
    gtk_button_set_label(btn, "...");
    dispatch_cb(action, full_path, "");
}

static void on_pin_file_clicked(GtkButton *btn, gpointer user_data) {
    on_radar_action_clicked(btn, "pin_file", (const char *)user_data);
}

static void on_unpin_file_clicked(GtkButton *btn, gpointer user_data) {
    on_radar_action_clicked(btn, "unpin_file", (const char *)user_data);
}

static void on_dehydrate_file_clicked(GtkButton *btn, gpointer user_data) {
    on_radar_action_clicked(btn, "dehydrate_file", (const char *)user_data);
}

static void on_free_cache_clicked(GtkButton *btn, gpointer user_data) {
    (void)user_data;
    gtk_widget_set_sensitive(GTK_WIDGET(btn), FALSE);
    dispatch_cb("free_cache", "", "");
}

static void on_radar_search_changed(GtkSearchEntry *entry, gpointer user_data) {
    (void)user_data;
    const char *txt = gtk_entry_get_text(GTK_ENTRY(entry));
    g_strlcpy(g_radar_query, txt ? txt : "", sizeof(g_radar_query));
    render_radar_list();
}

static void on_radar_filter_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    g_strlcpy(g_radar_filter, (const char *)user_data, sizeof(g_radar_filter));
    update_radar_filter_pills();
    render_radar_list();
}

static void on_radar_clear_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    (void)user_data;
    g_strlcpy(g_radar_filter, "all", sizeof(g_radar_filter));
    g_radar_query[0] = '\0';
    if (g_radar_search) gtk_entry_set_text(GTK_ENTRY(g_radar_search), "");
    update_radar_filter_pills();
    render_radar_list();
}

static void on_rename_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    gboolean en = is_en();
    DriveRowData *d = (DriveRowData *)user_data;
    /* Copy strings locally BEFORE gtk_dialog_run() because background 1.2s refresh can free `d`. */
    char *mnt = g_strdup(d->mountpoint);
    char *cur_name = g_strdup(d->drive_name);

    GtkWidget *dlg = gtk_dialog_new_with_buttons(
        en ? "Rename Drive Label" : "Ubah Label Drive",
        GTK_WINDOW(g_window),
        GTK_DIALOG_MODAL | GTK_DIALOG_DESTROY_WITH_PARENT,
        en ? "Cancel" : "Batal", GTK_RESPONSE_CANCEL,
        en ? "Save" : "Simpan", GTK_RESPONSE_OK,
        NULL
    );
    add_css_class(dlg, "glass-dialog");
    GtkWidget *content = gtk_dialog_get_content_area(GTK_DIALOG(dlg));
    gtk_container_set_border_width(GTK_CONTAINER(content), 16);
    gtk_box_set_spacing(GTK_BOX(content), 10);

    GtkWidget *lbl = gtk_label_new(
        en ? "Display name in your file manager:" : "Nama tampilan drive di Pengelola File:"
    );
    gtk_widget_set_halign(lbl, GTK_ALIGN_START);
    GtkWidget *entry = gtk_entry_new();
    gtk_entry_set_text(GTK_ENTRY(entry), cur_name);
    gtk_entry_set_activates_default(GTK_ENTRY(entry), TRUE);
    gtk_dialog_set_default_response(GTK_DIALOG(dlg), GTK_RESPONSE_OK);

    gtk_box_pack_start(GTK_BOX(content), lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(content), entry, FALSE, FALSE, 0);
    gtk_widget_show_all(dlg);

    if (gtk_dialog_run(GTK_DIALOG(dlg)) == GTK_RESPONSE_OK) {
        const char *new_name = gtk_entry_get_text(GTK_ENTRY(entry));
        if (new_name && *new_name) {
            dispatch_cb("rename_drive", mnt, new_name);
        }
    }
    gtk_widget_destroy(dlg);
    g_free(mnt);
    g_free(cur_name);
}

static void on_remove_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    gboolean en = is_en();
    DriveRowData *d = (DriveRowData *)user_data;
    /* Copy strings locally BEFORE gtk_dialog_run() to eliminate UAF if background ticker runs. */
    char *mnt = g_strdup(d->mountpoint);
    char *dname = g_strdup(d->drive_name);
    char *disp = g_strdup(d->display_mountpoint);

    GtkWidget *dlg = gtk_message_dialog_new(
        GTK_WINDOW(g_window),
        GTK_DIALOG_MODAL | GTK_DIALOG_DESTROY_WITH_PARENT,
        GTK_MESSAGE_WARNING,
        GTK_BUTTONS_OK_CANCEL,
        en ? "Disconnect drive '%s'?" : "Putuskan drive '%s'?",
        dname
    );
    add_css_class(dlg, "glass-dialog");
    gtk_message_dialog_format_secondary_text(
        GTK_MESSAGE_DIALOG(dlg),
        en ? "Mountpoint and local cache (%s) will be removed. All cloud files remain safe."
           : "Mountpoint dan cache lokal (%s) akan dihapus. File di cloud tetap aman.",
        disp
    );
    gint resp = gtk_dialog_run(GTK_DIALOG(dlg));
    gtk_widget_destroy(dlg);

    if (resp == GTK_RESPONSE_OK) {
        dispatch_cb("remove_drive", mnt, "");
    }
    g_free(mnt);
    g_free(dname);
    g_free(disp);
}

static void on_language_changed(GtkComboBox *combo, gpointer user_data) {
    (void)user_data;
    if (g_syncing_ui) return;
    int idx = gtk_combo_box_get_active(combo);
    const char *next_lang = (idx == 1) ? "en" : "id";
    g_strlcpy(g_language, next_lang, sizeof(g_language));
    apply_static_translations();
    render_cached_lists();
    dispatch_cb("set_language", next_lang, "");
}

static void on_settings_widget_changed(GtkWidget *w, gpointer user_data) {
    (void)w;
    (void)user_data;
    if (g_syncing_ui) return;
    g_settings_dirty = TRUE;
    if (g_set_saved_badge) {
        gtk_label_set_text(
            GTK_LABEL(g_set_saved_badge),
            is_en() ? "Unsaved changes ready" : "Ada perubahan belum disimpan"
        );
    }
}

static void set_cache_btn_path(const char *path) {
    if (!g_set_cache_btn) return;
    const char *label = (path && *path) ? path : "...";
    gtk_button_set_label(GTK_BUTTON(g_set_cache_btn), label);
    gtk_widget_set_tooltip_text(g_set_cache_btn, label);
    GtkWidget *child = gtk_bin_get_child(GTK_BIN(g_set_cache_btn));
    if (child && GTK_IS_LABEL(child)) {
        gtk_label_set_ellipsize(GTK_LABEL(child), PANGO_ELLIPSIZE_MIDDLE);
        gtk_label_set_xalign(GTK_LABEL(child), 0.0f);
    }
}

static void on_pick_cache_dir(GtkButton *btn, gpointer user_data) {
    (void)btn;
    (void)user_data;
    gboolean en = is_en();
    GtkWidget *fc = gtk_file_chooser_dialog_new(
        en ? "Choose Cache Directory (External/Non-Root Disk Recommended)"
           : "Pilih Folder Cache Baru (Disarankan Disk Non-Sistem)",
        GTK_WINDOW(g_window),
        GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER,
        en ? "Cancel" : "Batal", GTK_RESPONSE_CANCEL,
        en ? "Select Folder" : "Pilih Folder", GTK_RESPONSE_ACCEPT,
        NULL
    );
    if (g_selected_cache[0] != '\0') {
        gtk_file_chooser_set_current_folder(GTK_FILE_CHOOSER(fc), g_selected_cache);
    }
    if (gtk_dialog_run(GTK_DIALOG(fc)) == GTK_RESPONSE_ACCEPT) {
        char *path = gtk_file_chooser_get_filename(GTK_FILE_CHOOSER(fc));
        if (path) {
            g_strlcpy(g_selected_cache, path, sizeof(g_selected_cache));
            set_cache_btn_path(path);
            g_settings_dirty = TRUE;
            if (g_set_saved_badge) {
                gtk_label_set_text(
                    GTK_LABEL(g_set_saved_badge),
                    en ? "New cache location ready to apply" : "Lokasi cache baru siap diterapkan"
                );
            }
            g_free(path);
        }
    }
    gtk_widget_destroy(fc);
}

static void on_save_settings_clicked(GtkButton *btn, gpointer user_data) {
    (void)user_data;
    if (!g_set_log_combo || !g_set_cache_spin || !g_set_notif_chk || !g_set_lang_combo) return;

    char *lvl = gtk_combo_box_text_get_active_text(GTK_COMBO_BOX_TEXT(g_set_log_combo));
    int gb = gtk_spin_button_get_value_as_int(GTK_SPIN_BUTTON(g_set_cache_spin));
    int notif = gtk_toggle_button_get_active(GTK_TOGGLE_BUTTON(g_set_notif_chk)) ? 1 : 0;
    int lang_idx = gtk_combo_box_get_active(GTK_COMBO_BOX(g_set_lang_combo));
    const char *lang_code = (lang_idx == 1) ? "en" : "id";

    char arg1[160];
    snprintf(arg1, sizeof(arg1), "%s|%d|%d|%s", lvl ? lvl : "info", gb, notif, lang_code);
    gtk_widget_set_sensitive(GTK_WIDGET(btn), FALSE);
    g_settings_dirty = FALSE;
    if (g_set_saved_badge) {
        gtk_label_set_text(
            GTK_LABEL(g_set_saved_badge),
            is_en() ? "Saving settings..." : "Menyimpan pengaturan..."
        );
    }
    dispatch_cb("save_settings", arg1, g_selected_cache);
    if (lvl) g_free(lvl);
}

static void on_about_clicked(GtkButton *btn, gpointer user_data) {
    (void)btn;
    (void)user_data;
    gboolean en = is_en();
    GtkWidget *about = gtk_about_dialog_new();
    add_css_class(about, "glass-dialog");
    gtk_about_dialog_set_program_name(GTK_ABOUT_DIALOG(about), "OneRust");
    gtk_about_dialog_set_version(GTK_ABOUT_DIALOG(about), "0.1.0");
    gtk_about_dialog_set_comments(
        GTK_ABOUT_DIALOG(about),
        en ? "FUSE3 Files On-Demand client for Microsoft OneDrive with sparse caching, "
             "cloud thumbnails, and cross-disk cache relocation."
           : "Klien Files On-Demand FUSE3 untuk Microsoft OneDrive dengan cache sparse, "
             "thumbnail cloud ringan, dan relokasi cache lintas disk."
    );
    if (g_icon_path[0] != '\0') {
        GdkPixbuf *pix = gdk_pixbuf_new_from_file_at_scale(g_icon_path, 96, 96, TRUE, NULL);
        if (pix) {
            gtk_about_dialog_set_logo(GTK_ABOUT_DIALOG(about), pix);
            g_object_unref(pix);
        }
    }
    gtk_dialog_run(GTK_DIALOG(about));
    gtk_widget_destroy(about);
}

static gboolean on_window_delete(GtkWidget *w, GdkEvent *ev, gpointer user_data) {
    (void)ev;
    (void)user_data;
    gtk_widget_hide(w);
    return TRUE;
}

typedef struct {
    char *summary_text;
    char *cache_dir;
    char *log_level;
    char *language;
    char *icon_path;
    char *saved_human;
    char *local_cloud_human;
    guint64 cache_max_gb;
    guint64 cloud_total_bytes;
    guint64 local_cached_bytes;
    guint64 saved_bytes;
    guint64 total_files;
    guint64 cached_files;
    guint64 pinned_files;
    guint64 cloud_only_files;
    gboolean systemd_ready;
    gboolean notifications_enabled;
    GPtrArray *rows;
    GPtrArray *events;
    GPtrArray *radar;
} SnapshotUpdate;

static GtkWidget *build_drive_row(const DriveRowData *src) {
    DriveRowData *d = clone_row_data(src);
    gboolean en = is_en();
    GtkWidget *row = gtk_list_box_row_new();
    gtk_list_box_row_set_selectable(GTK_LIST_BOX_ROW(row), FALSE);

    GtkWidget *card = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    add_css_class(card, "glass-card");

    GtkWidget *left = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
    GtkWidget *top_line = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    GtkWidget *title_lbl = gtk_label_new(d->drive_name);
    add_css_class(title_lbl, "row-title");
    gtk_widget_set_halign(title_lbl, GTK_ALIGN_START);

    const char *pill_cls = "status-pill-offline";
    if (g_strcmp0(d->status_kind, "active") == 0) {
        pill_cls = "status-pill-active";
    } else if (g_strcmp0(d->status_kind, "syncing") == 0) {
        pill_cls = "status-pill-syncing";
    } else if (g_strcmp0(d->status_kind, "error") == 0) {
        pill_cls = "status-pill-error";
    }
    GtkWidget *pill = gtk_label_new(d->status_label);
    add_css_class(pill, pill_cls);
    gtk_widget_set_valign(pill, GTK_ALIGN_CENTER);
    if (d->detail_label && *d->detail_label) {
        gtk_widget_set_tooltip_text(pill, d->detail_label);
    }

    gtk_box_pack_start(GTK_BOX(top_line), title_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(top_line), pill, FALSE, FALSE, 0);

    GtkWidget *acc_line = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
    GtkWidget *acc_lbl = gtk_label_new(d->account);
    add_css_class(acc_lbl, "row-account");
    gtk_widget_set_halign(acc_lbl, GTK_ALIGN_START);
    GtkWidget *mnt_lbl = gtk_label_new(d->display_mountpoint);
    add_css_class(mnt_lbl, "row-meta");
    gtk_widget_set_halign(mnt_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(mnt_lbl), PANGO_ELLIPSIZE_MIDDLE);
    gtk_box_pack_start(GTK_BOX(acc_line), acc_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(acc_line), gtk_label_new("•"), FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(acc_line), mnt_lbl, TRUE, TRUE, 0);

    GtkWidget *detail_lbl = gtk_label_new(d->detail_label);
    add_css_class(detail_lbl, "row-meta");
    gtk_widget_set_halign(detail_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(detail_lbl), PANGO_ELLIPSIZE_END);
    if (d->detail_label && *d->detail_label) {
        gtk_widget_set_tooltip_text(detail_lbl, d->detail_label);
    }

    gtk_box_pack_start(GTK_BOX(left), top_line, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(left), acc_line, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(left), detail_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(card), left, TRUE, TRUE, 0);

    GtkWidget *open_btn = gtk_button_new_with_label(en ? "Open" : "Buka");
    add_css_class(open_btn, "glass-btn");
    gtk_button_set_image(GTK_BUTTON(open_btn),
                         gtk_image_new_from_icon_name("folder-open-symbolic", GTK_ICON_SIZE_BUTTON));
    gtk_button_set_always_show_image(GTK_BUTTON(open_btn), TRUE);
    gtk_widget_set_tooltip_text(open_btn, en ? "Open folder in file manager" : "Buka folder di Pengelola File");
    gtk_widget_set_valign(open_btn, GTK_ALIGN_CENTER);
    gtk_widget_set_sensitive(open_btn, d->active);
    g_signal_connect_data(open_btn, "clicked", G_CALLBACK(on_open_clicked),
                          dup_cstr(d->mountpoint), free_closure_str, 0);

    GtkWidget *sw = gtk_switch_new();
    gtk_switch_set_active(GTK_SWITCH(sw), d->active);
    gtk_widget_set_valign(sw, GTK_ALIGN_CENTER);
    gtk_widget_set_tooltip_text(sw, en ? "Enable or pause this mountpoint" : "Aktifkan atau jeda mountpoint ini");
    g_signal_connect_data(sw, "state-set", G_CALLBACK(on_switch_state_set),
                          dup_cstr(d->mountpoint), free_closure_str, 0);

    GtkWidget *menu_btn = gtk_menu_button_new();
    add_css_class(menu_btn, "glass-btn");
    gtk_button_set_image(GTK_BUTTON(menu_btn),
                         gtk_image_new_from_icon_name("view-more-symbolic", GTK_ICON_SIZE_BUTTON));
    gtk_widget_set_valign(menu_btn, GTK_ALIGN_CENTER);
    gtk_widget_set_tooltip_text(menu_btn, en ? "Drive Options" : "Opsi Drive");

    GtkWidget *pop = gtk_popover_new(menu_btn);
    add_css_class(pop, "glass-pop");
    gtk_menu_button_set_popover(GTK_MENU_BUTTON(menu_btn), pop);
    gtk_container_set_border_width(GTK_CONTAINER(pop), 8);

    GtkWidget *pop_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
    GtkWidget *rename_btn = gtk_model_button_new();
    gtk_button_set_label(GTK_BUTTON(rename_btn), en ? "Rename Drive Label..." : "Ubah Label Drive...");
    g_signal_connect(rename_btn, "clicked", G_CALLBACK(on_rename_clicked), d);

    GtkWidget *auto_chk = gtk_check_button_new_with_label(
        en ? "Start automatically on login" : "Mulai otomatis saat login"
    );
    gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(auto_chk), d->autostart);
    gtk_widget_set_sensitive(auto_chk, g_systemd_ready);
    if (!g_systemd_ready) {
        gtk_widget_set_tooltip_text(
            auto_chk,
            en ? "Install the systemd user unit to enable autostart"
               : "Pasang unit systemd user agar autostart aktif"
        );
    }
    g_signal_connect_data(auto_chk, "toggled", G_CALLBACK(on_autostart_toggled),
                          dup_cstr(d->mountpoint), free_closure_str, 0);

    GtkWidget *reauth_btn = gtk_model_button_new();
    gtk_button_set_label(GTK_BUTTON(reauth_btn), en ? "Re-authenticate..." : "Login Ulang Akun...");
    g_signal_connect_data(reauth_btn, "clicked", G_CALLBACK(on_reauth_clicked),
                          dup_cstr(d->mountpoint), free_closure_str, 0);

    GtkWidget *rm_btn = gtk_model_button_new();
    add_css_class(rm_btn, "danger-item");
    gtk_button_set_label(GTK_BUTTON(rm_btn), en ? "Disconnect & Remove" : "Putuskan & Hapus Drive");
    g_signal_connect(rm_btn, "clicked", G_CALLBACK(on_remove_clicked), d);

    gtk_box_pack_start(GTK_BOX(pop_box), rename_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(pop_box), auto_chk, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(pop_box), gtk_separator_new(GTK_ORIENTATION_HORIZONTAL), FALSE, FALSE, 3);
    gtk_box_pack_start(GTK_BOX(pop_box), reauth_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(pop_box), gtk_separator_new(GTK_ORIENTATION_HORIZONTAL), FALSE, FALSE, 3);
    gtk_box_pack_start(GTK_BOX(pop_box), rm_btn, FALSE, FALSE, 0);
    gtk_widget_show_all(pop_box);
    gtk_container_add(GTK_CONTAINER(pop), pop_box);

    gtk_box_pack_end(GTK_BOX(card), menu_btn, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(card), sw, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(card), open_btn, FALSE, FALSE, 0);

    g_object_set_data_full(G_OBJECT(row), "drive-row-data", d, free_row_data);
    gtk_container_add(GTK_CONTAINER(row), card);
    return row;
}

static GtkWidget *build_radar_row(const RadarRowData *src) {
    RadarRowData *r = clone_radar_data(src);
    gboolean en = is_en();
    GtkWidget *row = gtk_list_box_row_new();
    gtk_list_box_row_set_selectable(GTK_LIST_BOX_ROW(row), FALSE);

    GtkWidget *card = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    add_css_class(card, "glass-card");

    const char *chip_cls = "chip-cloud";
    const char *chip_txt = "CLOUD";
    if (r->pinned || g_strcmp0(r->state, "pinned") == 0) {
        chip_cls = "chip-pinned";
        chip_txt = en ? "PINNED" : "TERSEMAT";
    } else if (g_strcmp0(r->state, "cached") == 0) {
        chip_cls = "chip-cached";
        chip_txt = en ? "CACHED" : "LOKAL";
    }
    GtkWidget *chip = gtk_label_new(chip_txt);
    add_css_class(chip, chip_cls);
    gtk_widget_set_valign(chip, GTK_ALIGN_CENTER);

    GtkWidget *mid = gtk_box_new(GTK_ORIENTATION_VERTICAL, 3);
    GtkWidget *top = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    GtkWidget *t_lbl = gtk_label_new(r->name);
    add_css_class(t_lbl, "row-title");
    gtk_widget_set_halign(t_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(t_lbl), PANGO_ELLIPSIZE_MIDDLE);

    GtkWidget *sz_lbl = gtk_label_new(r->size_label);
    add_css_class(sz_lbl, "row-meta");
    gtk_widget_set_halign(sz_lbl, GTK_ALIGN_START);

    gtk_box_pack_start(GTK_BOX(top), t_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(top), sz_lbl, FALSE, FALSE, 0);

    GtkWidget *p_lbl = gtk_label_new(r->relative_path);
    add_css_class(p_lbl, "row-meta");
    gtk_widget_set_halign(p_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(p_lbl), PANGO_ELLIPSIZE_START);
    gtk_widget_set_tooltip_text(p_lbl, r->relative_path);

    gtk_box_pack_start(GTK_BOX(mid), top, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(mid), p_lbl, FALSE, FALSE, 0);

    GtkWidget *actions_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
    gtk_widget_set_valign(actions_box, GTK_ALIGN_CENTER);

    if (r->pinned || g_strcmp0(r->state, "pinned") == 0) {
        GtkWidget *unpin_btn = gtk_button_new_with_label(en ? "Unpin" : "Lepas");
        add_css_class(unpin_btn, "glass-btn");
        g_signal_connect_data(unpin_btn, "clicked", G_CALLBACK(on_unpin_file_clicked),
                              dup_cstr(r->full_path), free_closure_str, 0);
        GtkWidget *cloud_btn = gtk_button_new_with_label(en ? "Cloud-Only" : "Jadikan Cloud");
        add_css_class(cloud_btn, "glass-btn");
        g_signal_connect_data(cloud_btn, "clicked", G_CALLBACK(on_dehydrate_file_clicked),
                              dup_cstr(r->full_path), free_closure_str, 0);
        gtk_box_pack_start(GTK_BOX(actions_box), unpin_btn, FALSE, FALSE, 0);
        gtk_box_pack_start(GTK_BOX(actions_box), cloud_btn, FALSE, FALSE, 0);
    } else if (g_strcmp0(r->state, "cached") == 0) {
        GtkWidget *pin_btn = gtk_button_new_with_label(en ? "Pin Offline" : "Semat Offline");
        add_css_class(pin_btn, "glass-btn");
        g_signal_connect_data(pin_btn, "clicked", G_CALLBACK(on_pin_file_clicked),
                              dup_cstr(r->full_path), free_closure_str, 0);
        GtkWidget *cloud_btn = gtk_button_new_with_label(en ? "Cloud-Only" : "Jadikan Cloud");
        add_css_class(cloud_btn, "glass-btn");
        g_signal_connect_data(cloud_btn, "clicked", G_CALLBACK(on_dehydrate_file_clicked),
                              dup_cstr(r->full_path), free_closure_str, 0);
        gtk_box_pack_start(GTK_BOX(actions_box), pin_btn, FALSE, FALSE, 0);
        gtk_box_pack_start(GTK_BOX(actions_box), cloud_btn, FALSE, FALSE, 0);
    } else {
        GtkWidget *pin_btn = gtk_button_new_with_label(en ? "Pin Offline" : "Semat Offline");
        add_css_class(pin_btn, "glass-btn");
        g_signal_connect_data(pin_btn, "clicked", G_CALLBACK(on_pin_file_clicked),
                              dup_cstr(r->full_path), free_closure_str, 0);
        gtk_box_pack_start(GTK_BOX(actions_box), pin_btn, FALSE, FALSE, 0);
    }

    gtk_box_pack_start(GTK_BOX(card), chip, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(card), mid, TRUE, TRUE, 0);
    gtk_box_pack_end(GTK_BOX(card), actions_box, FALSE, FALSE, 0);

    g_object_set_data_full(G_OBJECT(row), "radar-row-data", r, free_radar_row_data);
    gtk_container_add(GTK_CONTAINER(row), card);
    return row;
}

static GtkWidget *build_event_row(const EventRowData *src) {
    EventRowData *e = clone_event_data(src);
    GtkWidget *row = gtk_list_box_row_new();
    gtk_list_box_row_set_selectable(GTK_LIST_BOX_ROW(row), FALSE);

    GtkWidget *card = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    add_css_class(card, "glass-card");

    GtkWidget *badge_lbl = gtk_label_new(e->badge);
    add_css_class(badge_lbl, "event-badge");
    gtk_widget_set_valign(badge_lbl, GTK_ALIGN_CENTER);

    GtkWidget *mid = gtk_box_new(GTK_ORIENTATION_VERTICAL, 3);
    GtkWidget *t_lbl = gtk_label_new(e->title);
    add_css_class(t_lbl, "row-title");
    gtk_widget_set_halign(t_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(t_lbl), PANGO_ELLIPSIZE_MIDDLE);

    GtkWidget *s_lbl = gtk_label_new(e->subtitle);
    add_css_class(s_lbl, "row-meta");
    gtk_widget_set_halign(s_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(s_lbl), PANGO_ELLIPSIZE_END);

    gtk_box_pack_start(GTK_BOX(mid), t_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(mid), s_lbl, FALSE, FALSE, 0);

    GtkWidget *open_btn = gtk_button_new_from_icon_name("folder-open-symbolic", GTK_ICON_SIZE_BUTTON);
    add_css_class(open_btn, "glass-btn");
    gtk_widget_set_tooltip_text(open_btn, is_en() ? "Open folder" : "Buka folder");
    gtk_widget_set_valign(open_btn, GTK_ALIGN_CENTER);
    g_signal_connect_data(open_btn, "clicked", G_CALLBACK(on_open_clicked),
                          dup_cstr(e->mountpoint), free_closure_str, 0);

    gtk_box_pack_start(GTK_BOX(card), badge_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(card), mid, TRUE, TRUE, 0);
    gtk_box_pack_end(GTK_BOX(card), open_btn, FALSE, FALSE, 0);

    g_object_set_data_full(G_OBJECT(row), "event-row-data", e, free_event_row_data);
    gtk_container_add(GTK_CONTAINER(row), card);
    return row;
}

static void sync_settings_widgets(void) {
    if (!g_set_log_combo || !g_set_cache_spin || !g_set_cache_btn || !g_set_notif_chk || !g_set_lang_combo) return;
    gtk_combo_box_set_active(GTK_COMBO_BOX(g_set_lang_combo), is_en() ? 1 : 0);

    const char *levels[] = {"info", "warn", "error", "debug", "trace"};
    for (int i = 0; i < 5; i++) {
        if (g_strcmp0(g_log_level, levels[i]) == 0) {
            gtk_combo_box_set_active(GTK_COMBO_BOX(g_set_log_combo), i);
            break;
        }
    }
    gtk_spin_button_set_value(GTK_SPIN_BUTTON(g_set_cache_spin), (double)g_cache_max_gb);
    g_strlcpy(g_selected_cache, g_cache_dir, sizeof(g_selected_cache));
    set_cache_btn_path(g_cache_dir);
    gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(g_set_notif_chk), g_notifications_enabled);
}

static gboolean apply_snapshot_idle(gpointer user_data) {
    SnapshotUpdate *u = (SnapshotUpdate *)user_data;
    if (!g_window) {
        g_ptr_array_free(u->rows, TRUE);
        g_ptr_array_free(u->events, TRUE);
        g_ptr_array_free(u->radar, TRUE);
        g_free(u->summary_text);
        g_free(u->cache_dir);
        g_free(u->log_level);
        g_free(u->language);
        g_free(u->icon_path);
        g_free(u->saved_human);
        g_free(u->local_cloud_human);
        g_free(u);
        return G_SOURCE_REMOVE;
    }

    g_syncing_ui = TRUE;
    gboolean config_changed = !g_settings_initialized
        || g_strcmp0(g_cache_dir, u->cache_dir) != 0
        || g_strcmp0(g_log_level, u->log_level) != 0
        || g_strcmp0(g_language, u->language) != 0
        || g_cache_max_gb != u->cache_max_gb
        || g_notifications_enabled != u->notifications_enabled;

    gboolean icon_changed = g_strcmp0(g_icon_path, u->icon_path) != 0;

    g_strlcpy(g_cache_dir, u->cache_dir, sizeof(g_cache_dir));
    g_strlcpy(g_log_level, u->log_level, sizeof(g_log_level));
    g_strlcpy(g_language, u->language, sizeof(g_language));
    g_strlcpy(g_icon_path, u->icon_path, sizeof(g_icon_path));
    g_strlcpy(g_saved_human, u->saved_human, sizeof(g_saved_human));
    g_strlcpy(g_local_cloud_human, u->local_cloud_human, sizeof(g_local_cloud_human));
    g_cache_max_gb = u->cache_max_gb;
    g_cloud_total_bytes = u->cloud_total_bytes;
    g_local_cached_bytes = u->local_cached_bytes;
    g_saved_bytes = u->saved_bytes;
    g_total_files = u->total_files;
    g_cached_files = u->cached_files;
    g_pinned_files = u->pinned_files;
    g_cloud_only_files = u->cloud_only_files;
    g_systemd_ready = u->systemd_ready;
    g_notifications_enabled = u->notifications_enabled;

    if (icon_changed && g_logo_img && g_icon_path[0] != '\0') {
        GdkPixbuf *pix = gdk_pixbuf_new_from_file_at_scale(g_icon_path, 34, 34, TRUE, NULL);
        if (pix) {
            gtk_image_set_from_pixbuf(GTK_IMAGE(g_logo_img), pix);
            gtk_window_set_icon(GTK_WINDOW(g_window), pix);
            g_object_unref(pix);
        }
    }

    if (g_summary_label) {
        gtk_label_set_text(GTK_LABEL(g_summary_label), u->summary_text);
    }
    if (g_rail_cache_label) {
        char rail_txt[1280];
        snprintf(
            rail_txt, sizeof(rail_txt),
            is_en() ? "Limit %llu GB • %s" : "Batas %llu GB • %s",
            (unsigned long long)g_cache_max_gb, g_cache_dir
        );
        gtk_label_set_text(GTK_LABEL(g_rail_cache_label), rail_txt);
        gtk_widget_set_tooltip_text(g_rail_cache_label, g_cache_dir);
    }
    if (g_telemetry_ring) {
        gtk_widget_queue_draw(g_telemetry_ring);
    }

    if (g_rows_cache) g_ptr_array_free(g_rows_cache, TRUE);
    if (g_events_cache) g_ptr_array_free(g_events_cache, TRUE);
    if (g_radar_cache) g_ptr_array_free(g_radar_cache, TRUE);
    g_rows_cache = u->rows;
    g_events_cache = u->events;
    g_radar_cache = u->radar;

    apply_static_translations();

    if (g_save_btn) {
        gtk_widget_set_sensitive(g_save_btn, TRUE);
    }
    if (!g_settings_dirty && config_changed) {
        sync_settings_widgets();
        if (g_settings_initialized && g_set_saved_badge) {
            gtk_label_set_text(
                GTK_LABEL(g_set_saved_badge),
                is_en() ? "Settings saved & active" : "Pengaturan tersimpan & aktif"
            );
        }
        g_settings_initialized = TRUE;
    }

    render_cached_lists();

    g_syncing_ui = FALSE;
    g_free(u->summary_text);
    g_free(u->cache_dir);
    g_free(u->log_level);
    g_free(u->language);
    g_free(u->icon_path);
    g_free(u->saved_human);
    g_free(u->local_cloud_human);
    g_free(u);
    return G_SOURCE_REMOVE;
}

typedef struct {
    char *title;
    char *body;
    gboolean is_error;
} AlertMsg;

static gboolean show_alert_idle(gpointer data) {
    AlertMsg *m = (AlertMsg *)data;
    GtkWidget *dlg = gtk_message_dialog_new(
        GTK_WINDOW(g_window),
        GTK_DIALOG_MODAL | GTK_DIALOG_DESTROY_WITH_PARENT,
        m->is_error ? GTK_MESSAGE_ERROR : GTK_MESSAGE_INFO,
        GTK_BUTTONS_CLOSE,
        "%s",
        m->title
    );
    add_css_class(dlg, "glass-dialog");
    if (m->body && *m->body) {
        gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dlg), "%s", m->body);
    }
    gtk_dialog_run(GTK_DIALOG(dlg));
    gtk_widget_destroy(dlg);
    g_free(m->title);
    g_free(m->body);
    g_free(m);
    return G_SOURCE_REMOVE;
}

static gboolean show_window_idle(gpointer data) {
    (void)data;
    if (g_window) {
        gtk_widget_show_all(g_window);
        render_cached_lists();
        gtk_window_present(GTK_WINDOW(g_window));
    }
    return G_SOURCE_REMOVE;
}

static gboolean quit_app_idle(gpointer data) {
    (void)data;
    if (g_app) {
        g_application_quit(G_APPLICATION(g_app));
    }
    return G_SOURCE_REMOVE;
}

static GtkWidget *make_nav_button(const char *label, const char *icon_name, const char *page_name, GtkWidget **out_lbl) {
    GtkWidget *btn = gtk_button_new();
    add_css_class(btn, "nav-pill");
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
    GtkWidget *ico = gtk_image_new_from_icon_name(icon_name, GTK_ICON_SIZE_MENU);
    GtkWidget *lbl = gtk_label_new(label);
    gtk_widget_set_halign(lbl, GTK_ALIGN_START);
    gtk_box_pack_start(GTK_BOX(box), ico, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(box), lbl, TRUE, TRUE, 0);
    gtk_container_add(GTK_CONTAINER(btn), box);
    g_signal_connect(btn, "clicked", G_CALLBACK(on_nav_clicked), (gpointer)page_name);
    if (out_lbl) *out_lbl = lbl;
    return btn;
}

static GtkWidget *make_filter_pill(const char *label, const char *filter_key) {
    GtkWidget *btn = gtk_button_new_with_label(label);
    add_css_class(btn, "filter-pill");
    g_signal_connect(btn, "clicked", G_CALLBACK(on_radar_filter_clicked), (gpointer)filter_key);
    return btn;
}

static void on_activate(GtkApplication *app, gpointer user_data) {
    (void)user_data;
    if (g_window) {
        show_window_idle(NULL);
        return;
    }

    GtkCssProvider *provider = gtk_css_provider_new();
    gtk_css_provider_load_from_data(provider, GLASS_CSS, -1, NULL);
    gtk_style_context_add_provider_for_screen(
        gdk_screen_get_default(),
        GTK_STYLE_PROVIDER(provider),
        GTK_STYLE_PROVIDER_PRIORITY_APPLICATION
    );
    g_object_unref(provider);

    g_window = gtk_application_window_new(app);
    add_css_class(g_window, "glass-shell");
    gtk_widget_set_size_request(g_window, 780, 500);
    gtk_window_set_default_size(GTK_WINDOW(g_window), 940, 600);
    gtk_window_set_position(GTK_WINDOW(g_window), GTK_WIN_POS_CENTER);

    GdkScreen *screen = gtk_widget_get_screen(g_window);
    GdkVisual *visual = gdk_screen_get_rgba_visual(screen);
    if (visual != NULL && gdk_screen_is_composited(screen)) {
        gtk_widget_set_visual(g_window, visual);
        gtk_widget_set_app_paintable(g_window, TRUE);
    }

    g_signal_connect(g_window, "realize", G_CALLBACK(on_window_realize), NULL);
    g_signal_connect(g_window, "draw", G_CALLBACK(on_window_draw), NULL);
    g_signal_connect(g_window, "delete-event", G_CALLBACK(on_window_delete), NULL);

    g_header = gtk_header_bar_new();
    add_css_class(g_header, "glass-header");
    gtk_header_bar_set_show_close_button(GTK_HEADER_BAR(g_header), TRUE);
    gtk_header_bar_set_title(GTK_HEADER_BAR(g_header), "OneRust");
    gtk_header_bar_set_subtitle(GTK_HEADER_BAR(g_header), "OneDrive • Files On-Demand");
    gtk_window_set_titlebar(GTK_WINDOW(g_window), g_header);

    g_about_btn = gtk_button_new_from_icon_name("help-about-symbolic", GTK_ICON_SIZE_BUTTON);
    gtk_widget_set_tooltip_text(g_about_btn, "Tentang OneRust");
    g_signal_connect(g_about_btn, "clicked", G_CALLBACK(on_about_clicked), NULL);
    gtk_header_bar_pack_end(GTK_HEADER_BAR(g_header), g_about_btn);

    GtkWidget *root_hbox = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);

    /* Left Frosted Glass Navigation Rail */
    GtkWidget *sidebar = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    add_css_class(sidebar, "glass-sidebar");
    gtk_widget_set_size_request(sidebar, 240, -1);

    GtkWidget *brand_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
    g_logo_img = gtk_image_new_from_icon_name("weather-few-clouds-symbolic", GTK_ICON_SIZE_DND);
    GtkWidget *brand_title = gtk_label_new("ONERUST");
    add_css_class(brand_title, "brand-title");
    GtkWidget *ver_pill = gtk_label_new("v0.1.0");
    add_css_class(ver_pill, "version-pill");
    gtk_widget_set_valign(ver_pill, GTK_ALIGN_CENTER);
    gtk_box_pack_start(GTK_BOX(brand_row), g_logo_img, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(brand_row), brand_title, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(brand_row), ver_pill, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(sidebar), brand_row, FALSE, FALSE, 4);

    g_add_cta = gtk_button_new_with_label("+ Tambah Drive");
    add_css_class(g_add_cta, "cta-primary");
    g_signal_connect(g_add_cta, "clicked", G_CALLBACK(on_add_account_clicked), NULL);
    gtk_box_pack_start(GTK_BOX(sidebar), g_add_cta, FALSE, FALSE, 2);

    g_nav_drives_btn = make_nav_button("Drive Saya", "drive-harddisk-symbolic", "drives", &g_nav_drives_lbl);
    add_css_class(g_nav_drives_btn, "nav-pill-active");
    g_nav_radar_btn = make_nav_button("Radar On-Demand", "system-search-symbolic", "radar", &g_nav_radar_lbl);
    g_nav_activity_btn = make_nav_button("Aktivitas Live", "view-list-symbolic", "activity", &g_nav_activity_lbl);
    g_nav_settings_btn = make_nav_button("Pengaturan", "preferences-system-symbolic", "settings", &g_nav_settings_lbl);

    gtk_box_pack_start(GTK_BOX(sidebar), g_nav_drives_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(sidebar), g_nav_radar_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(sidebar), g_nav_activity_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(sidebar), g_nav_settings_btn, FALSE, FALSE, 0);

    GtkWidget *spacer = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    gtk_box_pack_start(GTK_BOX(sidebar), spacer, TRUE, TRUE, 0);

    /* Flush Precision Instrument Telemetry Footer */
    GtkWidget *tele_foot = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
    add_css_class(tele_foot, "rail-instrument");

    GtkWidget *ring_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
    g_telemetry_ring = gtk_drawing_area_new();
    gtk_widget_set_size_request(g_telemetry_ring, 50, 50);
    g_signal_connect(g_telemetry_ring, "draw", G_CALLBACK(on_telemetry_ring_draw), NULL);

    GtkWidget *ring_meta = gtk_box_new(GTK_ORIENTATION_VERTICAL, 2);
    g_ring_title_lbl = gtk_label_new("Ruang Dihemat");
    add_css_class(g_ring_title_lbl, "telemetry-title");
    gtk_widget_set_halign(g_ring_title_lbl, GTK_ALIGN_START);
    g_ring_value_lbl = gtk_label_new("0 B dihemat");
    add_css_class(g_ring_value_lbl, "telemetry-value");
    gtk_widget_set_halign(g_ring_value_lbl, GTK_ALIGN_START);
    g_ring_sub_lbl = gtk_label_new("0 B / 0 B");
    add_css_class(g_ring_sub_lbl, "telemetry-sub");
    gtk_widget_set_halign(g_ring_sub_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(g_ring_sub_lbl), PANGO_ELLIPSIZE_END);
    gtk_box_pack_start(GTK_BOX(ring_meta), g_ring_title_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(ring_meta), g_ring_value_lbl, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(ring_meta), g_ring_sub_lbl, FALSE, FALSE, 0);

    gtk_box_pack_start(GTK_BOX(ring_row), g_telemetry_ring, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(ring_row), ring_meta, TRUE, TRUE, 0);

    g_summary_label = gtk_label_new("Loading...");
    add_css_class(g_summary_label, "telemetry-sub");
    gtk_widget_set_halign(g_summary_label, GTK_ALIGN_START);
    gtk_label_set_line_wrap(GTK_LABEL(g_summary_label), TRUE);

    g_rail_cache_label = gtk_label_new("");
    add_css_class(g_rail_cache_label, "telemetry-sub");
    gtk_widget_set_halign(g_rail_cache_label, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(g_rail_cache_label), PANGO_ELLIPSIZE_MIDDLE);

    gtk_box_pack_start(GTK_BOX(tele_foot), ring_row, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(tele_foot), g_summary_label, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(tele_foot), g_rail_cache_label, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(sidebar), tele_foot, FALSE, FALSE, 0);

    /* Right Workspace Stack */
    g_main_stack = gtk_stack_new();
    add_css_class(g_main_stack, "workspace-area");
    gtk_stack_set_transition_type(GTK_STACK(g_main_stack), GTK_STACK_TRANSITION_TYPE_CROSSFADE);
    gtk_stack_set_transition_duration(GTK_STACK(g_main_stack), 160);

    /* Page 1: Drive Saya / My Drives */
    GtkWidget *drives_page = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    g_d_head = gtk_label_new("Drive Terhubung");
    add_css_class(g_d_head, "page-heading");
    gtk_widget_set_halign(g_d_head, GTK_ALIGN_START);
    g_d_sub = gtk_label_new("");
    add_css_class(g_d_sub, "page-subheading");
    gtk_widget_set_halign(g_d_sub, GTK_ALIGN_START);
    gtk_label_set_line_wrap(GTK_LABEL(g_d_sub), TRUE);
    gtk_box_pack_start(GTK_BOX(drives_page), g_d_head, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(drives_page), g_d_sub, FALSE, FALSE, 0);

    g_scroll_box = gtk_scrolled_window_new(NULL, NULL);
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(g_scroll_box),
                                   GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
    g_listbox = gtk_list_box_new();
    add_css_class(g_listbox, "glass-list");
    gtk_container_add(GTK_CONTAINER(g_scroll_box), g_listbox);
    gtk_box_pack_start(GTK_BOX(drives_page), g_scroll_box, TRUE, TRUE, 0);

    g_empty_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    add_css_class(g_empty_box, "empty-state");
    gtk_widget_set_valign(g_empty_box, GTK_ALIGN_CENTER);
    gtk_widget_set_halign(g_empty_box, GTK_ALIGN_CENTER);
    g_empty_title = gtk_label_new("");
    add_css_class(g_empty_title, "page-heading");
    g_empty_desc = gtk_label_new("");
    add_css_class(g_empty_desc, "page-subheading");
    gtk_label_set_line_wrap(GTK_LABEL(g_empty_desc), TRUE);
    gtk_label_set_justify(GTK_LABEL(g_empty_desc), GTK_JUSTIFY_CENTER);
    g_empty_cta = gtk_button_new_with_label("+ Hubungkan Akun Pertama");
    add_css_class(g_empty_cta, "cta-primary");
    g_signal_connect(g_empty_cta, "clicked", G_CALLBACK(on_add_account_clicked), NULL);
    gtk_box_pack_start(GTK_BOX(g_empty_box), g_empty_title, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(g_empty_box), g_empty_desc, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(g_empty_box), g_empty_cta, FALSE, FALSE, 6);
    gtk_box_pack_start(GTK_BOX(drives_page), g_empty_box, TRUE, TRUE, 0);

    /* Page 2: On-Demand Radar */
    GtkWidget *radar_page = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    GtkWidget *radar_top = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
    GtkWidget *radar_titles = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
    g_r_head = gtk_label_new("Radar On-Demand & Cache");
    add_css_class(g_r_head, "page-heading");
    gtk_widget_set_halign(g_r_head, GTK_ALIGN_START);
    g_r_sub = gtk_label_new("");
    add_css_class(g_r_sub, "page-subheading");
    gtk_widget_set_halign(g_r_sub, GTK_ALIGN_START);
    gtk_label_set_line_wrap(GTK_LABEL(g_r_sub), TRUE);
    gtk_box_pack_start(GTK_BOX(radar_titles), g_r_head, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(radar_titles), g_r_sub, FALSE, FALSE, 0);

    g_free_cache_btn = gtk_button_new_with_label("Kosongkan Cache Tak Disemat");
    add_css_class(g_free_cache_btn, "glass-btn");
    gtk_widget_set_valign(g_free_cache_btn, GTK_ALIGN_CENTER);
    g_signal_connect(g_free_cache_btn, "clicked", G_CALLBACK(on_free_cache_clicked), NULL);

    gtk_box_pack_start(GTK_BOX(radar_top), radar_titles, TRUE, TRUE, 0);
    gtk_box_pack_end(GTK_BOX(radar_top), g_free_cache_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(radar_page), radar_top, FALSE, FALSE, 0);

    /* Search & Status Filter Bar */
    GtkWidget *radar_toolbar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    g_radar_search = gtk_search_entry_new();
    g_signal_connect(g_radar_search, "search-changed", G_CALLBACK(on_radar_search_changed), NULL);
    g_flt_all = make_filter_pill("Semua", "all");
    add_css_class(g_flt_all, "filter-pill-active");
    g_flt_pinned = make_filter_pill("Tersemat", "pinned");
    g_flt_cached = make_filter_pill("Lokal", "cached");
    g_flt_cloud = make_filter_pill("Cloud", "cloud");

    gtk_box_pack_start(GTK_BOX(radar_toolbar), g_radar_search, TRUE, TRUE, 0);
    gtk_box_pack_start(GTK_BOX(radar_toolbar), g_flt_all, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(radar_toolbar), g_flt_pinned, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(radar_toolbar), g_flt_cached, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(radar_toolbar), g_flt_cloud, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(radar_page), radar_toolbar, FALSE, FALSE, 0);

    GtkWidget *kpi_strip = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    add_css_class(kpi_strip, "kpi-strip");
    g_radar_kpi_lbl = gtk_label_new("0 file terindeks");
    add_css_class(g_radar_kpi_lbl, "telemetry-sub");
    gtk_widget_set_halign(g_radar_kpi_lbl, GTK_ALIGN_START);
    gtk_label_set_ellipsize(GTK_LABEL(g_radar_kpi_lbl), PANGO_ELLIPSIZE_END);
    gtk_box_pack_start(GTK_BOX(kpi_strip), g_radar_kpi_lbl, TRUE, TRUE, 0);
    gtk_box_pack_start(GTK_BOX(radar_page), kpi_strip, FALSE, FALSE, 0);

    g_radar_scroll_box = gtk_scrolled_window_new(NULL, NULL);
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(g_radar_scroll_box),
                                   GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
    g_radar_listbox = gtk_list_box_new();
    add_css_class(g_radar_listbox, "glass-list");
    gtk_container_add(GTK_CONTAINER(g_radar_scroll_box), g_radar_listbox);
    gtk_box_pack_start(GTK_BOX(radar_page), g_radar_scroll_box, TRUE, TRUE, 0);

    g_radar_empty_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 10);
    add_css_class(g_radar_empty_box, "empty-state");
    gtk_widget_set_valign(g_radar_empty_box, GTK_ALIGN_CENTER);
    gtk_widget_set_halign(g_radar_empty_box, GTK_ALIGN_CENTER);
    g_radar_empty_title = gtk_label_new("");
    add_css_class(g_radar_empty_title, "page-heading");
    g_radar_empty_desc = gtk_label_new("");
    add_css_class(g_radar_empty_desc, "page-subheading");
    gtk_label_set_line_wrap(GTK_LABEL(g_radar_empty_desc), TRUE);
    gtk_label_set_justify(GTK_LABEL(g_radar_empty_desc), GTK_JUSTIFY_CENTER);
    g_radar_clear_btn = gtk_button_new_with_label("Reset Filter");
    add_css_class(g_radar_clear_btn, "glass-btn");
    gtk_widget_set_halign(g_radar_clear_btn, GTK_ALIGN_CENTER);
    g_signal_connect(g_radar_clear_btn, "clicked", G_CALLBACK(on_radar_clear_clicked), NULL);
    gtk_box_pack_start(GTK_BOX(g_radar_empty_box), g_radar_empty_title, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(g_radar_empty_box), g_radar_empty_desc, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(g_radar_empty_box), g_radar_clear_btn, FALSE, FALSE, 4);
    gtk_box_pack_start(GTK_BOX(radar_page), g_radar_empty_box, TRUE, TRUE, 0);

    /* Page 3: Aktivitas Live / Live Activity */
    GtkWidget *events_page = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    g_e_head = gtk_label_new("Aktivitas Sinkronisasi Live");
    add_css_class(g_e_head, "page-heading");
    gtk_widget_set_halign(g_e_head, GTK_ALIGN_START);
    g_e_sub = gtk_label_new("");
    add_css_class(g_e_sub, "page-subheading");
    gtk_widget_set_halign(g_e_sub, GTK_ALIGN_START);
    gtk_label_set_line_wrap(GTK_LABEL(g_e_sub), TRUE);
    gtk_box_pack_start(GTK_BOX(events_page), g_e_head, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(events_page), g_e_sub, FALSE, FALSE, 0);

    g_event_scroll_box = gtk_scrolled_window_new(NULL, NULL);
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(g_event_scroll_box),
                                   GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
    g_event_listbox = gtk_list_box_new();
    add_css_class(g_event_listbox, "glass-list");
    gtk_container_add(GTK_CONTAINER(g_event_scroll_box), g_event_listbox);
    gtk_box_pack_start(GTK_BOX(events_page), g_event_scroll_box, TRUE, TRUE, 0);

    g_event_empty_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 10);
    add_css_class(g_event_empty_box, "empty-state");
    gtk_widget_set_valign(g_event_empty_box, GTK_ALIGN_CENTER);
    gtk_widget_set_halign(g_event_empty_box, GTK_ALIGN_CENTER);
    g_ev_empty_title = gtk_label_new("");
    add_css_class(g_ev_empty_title, "page-heading");
    g_ev_empty_desc = gtk_label_new("");
    add_css_class(g_ev_empty_desc, "page-subheading");
    gtk_label_set_line_wrap(GTK_LABEL(g_ev_empty_desc), TRUE);
    gtk_label_set_justify(GTK_LABEL(g_ev_empty_desc), GTK_JUSTIFY_CENTER);
    gtk_box_pack_start(GTK_BOX(g_event_empty_box), g_ev_empty_title, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(g_event_empty_box), g_ev_empty_desc, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(events_page), g_event_empty_box, TRUE, TRUE, 0);

    /* Page 4: Pengaturan / Settings (Scrollable for compact windows) */
    GtkWidget *settings_page = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    g_s_head = gtk_label_new("Pengaturan & Penyimpanan");
    add_css_class(g_s_head, "page-heading");
    gtk_widget_set_halign(g_s_head, GTK_ALIGN_START);
    g_s_sub = gtk_label_new("");
    add_css_class(g_s_sub, "page-subheading");
    gtk_widget_set_halign(g_s_sub, GTK_ALIGN_START);
    gtk_label_set_line_wrap(GTK_LABEL(g_s_sub), TRUE);
    gtk_box_pack_start(GTK_BOX(settings_page), g_s_head, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(settings_page), g_s_sub, FALSE, FALSE, 0);

    GtkWidget *s_scroll = gtk_scrolled_window_new(NULL, NULL);
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(s_scroll),
                                   GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);

    GtkWidget *s_card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 14);
    add_css_class(s_card, "settings-card");

    GtkWidget *r_lang = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    g_lbl_lang = gtk_label_new("Bahasa Tampilan:");
    add_css_class(g_lbl_lang, "settings-label");
    g_set_lang_combo = gtk_combo_box_text_new();
    gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(g_set_lang_combo), "Bahasa Indonesia");
    gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(g_set_lang_combo), "English");
    gtk_combo_box_set_active(GTK_COMBO_BOX(g_set_lang_combo), 1);
    g_signal_connect(g_set_lang_combo, "changed", G_CALLBACK(on_language_changed), NULL);
    gtk_box_pack_start(GTK_BOX(r_lang), g_lbl_lang, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(r_lang), g_set_lang_combo, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(s_card), r_lang, FALSE, FALSE, 0);

    GtkWidget *r_cache = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    g_lbl_cache = gtk_label_new("Lokasi Folder Cache:");
    add_css_class(g_lbl_cache, "settings-label");
    g_set_cache_btn = gtk_button_new_with_label("...");
    add_css_class(g_set_cache_btn, "glass-btn");
    gtk_widget_set_hexpand(g_set_cache_btn, TRUE);
    set_cache_btn_path(g_cache_dir);
    g_signal_connect(g_set_cache_btn, "clicked", G_CALLBACK(on_pick_cache_dir), NULL);
    gtk_box_pack_start(GTK_BOX(r_cache), g_lbl_cache, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(r_cache), g_set_cache_btn, TRUE, TRUE, 0);
    gtk_box_pack_start(GTK_BOX(s_card), r_cache, FALSE, FALSE, 0);

    GtkWidget *r_size = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    g_lbl_size = gtk_label_new("Batas Cache Maksimal (GB):");
    add_css_class(g_lbl_size, "settings-label");
    g_set_cache_spin = gtk_spin_button_new_with_range(1, 2000, 1);
    g_signal_connect(g_set_cache_spin, "value-changed", G_CALLBACK(on_settings_widget_changed), NULL);
    gtk_box_pack_start(GTK_BOX(r_size), g_lbl_size, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(r_size), g_set_cache_spin, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(s_card), r_size, FALSE, FALSE, 0);

    GtkWidget *r_log = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    g_lbl_log = gtk_label_new("Level Log:");
    add_css_class(g_lbl_log, "settings-label");
    g_set_log_combo = gtk_combo_box_text_new();
    const char *levels[] = {"info", "warn", "error", "debug", "trace"};
    for (int i = 0; i < 5; i++) {
        gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(g_set_log_combo), levels[i]);
    }
    gtk_combo_box_set_active(GTK_COMBO_BOX(g_set_log_combo), 0);
    g_signal_connect(g_set_log_combo, "changed", G_CALLBACK(on_settings_widget_changed), NULL);
    gtk_box_pack_start(GTK_BOX(r_log), g_lbl_log, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(r_log), g_set_log_combo, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(s_card), r_log, FALSE, FALSE, 0);

    g_set_notif_chk = gtk_check_button_new_with_label(
        "Tampilkan notifikasi desktop saat file baru masuk ke cloud"
    );
    add_css_class(g_set_notif_chk, "settings-label");
    g_signal_connect(g_set_notif_chk, "toggled", G_CALLBACK(on_settings_widget_changed), NULL);
    gtk_box_pack_start(GTK_BOX(s_card), g_set_notif_chk, FALSE, FALSE, 2);

    GtkWidget *s_footer = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
    g_set_saved_badge = gtk_label_new("Aman memindahkan cache lintas disk");
    add_css_class(g_set_saved_badge, "settings-hint");
    gtk_widget_set_halign(g_set_saved_badge, GTK_ALIGN_START);
    g_save_btn = gtk_button_new_with_label("Simpan & Terapkan");
    add_css_class(g_save_btn, "cta-primary");
    g_signal_connect(g_save_btn, "clicked", G_CALLBACK(on_save_settings_clicked), NULL);
    gtk_box_pack_start(GTK_BOX(s_footer), g_set_saved_badge, TRUE, TRUE, 0);
    gtk_box_pack_end(GTK_BOX(s_footer), g_save_btn, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(s_card), s_footer, FALSE, FALSE, 6);

    gtk_container_add(GTK_CONTAINER(s_scroll), s_card);
    gtk_box_pack_start(GTK_BOX(settings_page), s_scroll, TRUE, TRUE, 0);

    gtk_stack_add_named(GTK_STACK(g_main_stack), drives_page, "drives");
    gtk_stack_add_named(GTK_STACK(g_main_stack), radar_page, "radar");
    gtk_stack_add_named(GTK_STACK(g_main_stack), events_page, "activity");
    gtk_stack_add_named(GTK_STACK(g_main_stack), settings_page, "settings");
    gtk_stack_set_visible_child_name(GTK_STACK(g_main_stack), "drives");

    gtk_box_pack_start(GTK_BOX(root_hbox), sidebar, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(root_hbox), g_main_stack, TRUE, TRUE, 0);
    gtk_container_add(GTK_CONTAINER(g_window), root_hbox);

    apply_static_translations();
    g_application_hold(G_APPLICATION(app));

    if (!g_start_hidden) {
        show_window_idle(NULL);
    }
    dispatch_cb("refresh", "", "");
}

int onerust_ui_run(onerust_ui_cb_t cb, int start_hidden) {
    g_cb = cb;
    g_start_hidden = start_hidden ? TRUE : FALSE;

    g_app = gtk_application_new("io.github.onerust.Console", G_APPLICATION_DEFAULT_FLAGS);
    g_signal_connect(g_app, "activate", G_CALLBACK(on_activate), NULL);
    int status = g_application_run(G_APPLICATION(g_app), 0, NULL);
    g_object_unref(g_app);
    g_app = NULL;
    return status;
}

void onerust_ui_begin_update(
    const char *summary_text,
    const char *cache_dir,
    const char *log_level,
    const char *language,
    const char *icon_path,
    const char *saved_human,
    const char *local_cloud_human,
    unsigned long long cache_max_gb,
    unsigned long long cloud_total_bytes,
    unsigned long long local_cached_bytes,
    unsigned long long saved_bytes,
    unsigned long long total_files,
    unsigned long long cached_files,
    unsigned long long pinned_files,
    unsigned long long cloud_only_files,
    int systemd_ready,
    int notifications_enabled,
    void **out_handle
) {
    SnapshotUpdate *u = g_new0(SnapshotUpdate, 1);
    u->summary_text = dup_cstr(summary_text);
    u->cache_dir = dup_cstr(cache_dir);
    u->log_level = dup_cstr(log_level);
    u->language = dup_cstr(language);
    u->icon_path = dup_cstr(icon_path);
    u->saved_human = dup_cstr(saved_human);
    u->local_cloud_human = dup_cstr(local_cloud_human);
    u->cache_max_gb = cache_max_gb;
    u->cloud_total_bytes = cloud_total_bytes;
    u->local_cached_bytes = local_cached_bytes;
    u->saved_bytes = saved_bytes;
    u->total_files = total_files;
    u->cached_files = cached_files;
    u->pinned_files = pinned_files;
    u->cloud_only_files = cloud_only_files;
    u->systemd_ready = systemd_ready ? TRUE : FALSE;
    u->notifications_enabled = notifications_enabled ? TRUE : FALSE;
    u->rows = g_ptr_array_new_with_free_func(free_row_data);
    u->events = g_ptr_array_new_with_free_func(free_event_row_data);
    u->radar = g_ptr_array_new_with_free_func(free_radar_row_data);
    *out_handle = u;
}

void onerust_ui_push_row(
    void *handle,
    const char *mountpoint,
    const char *display_mountpoint,
    const char *drive_name,
    const char *account,
    const char *status_kind,
    const char *status_label,
    const char *detail_label,
    int active,
    int autostart
) {
    SnapshotUpdate *u = (SnapshotUpdate *)handle;
    DriveRowData *d = g_new0(DriveRowData, 1);
    d->mountpoint = dup_cstr(mountpoint);
    d->display_mountpoint = dup_cstr(display_mountpoint);
    d->drive_name = dup_cstr(drive_name);
    d->account = dup_cstr(account);
    d->status_kind = dup_cstr(status_kind);
    d->status_label = dup_cstr(status_label);
    d->detail_label = dup_cstr(detail_label);
    d->active = active ? TRUE : FALSE;
    d->autostart = autostart ? TRUE : FALSE;
    g_ptr_array_add(u->rows, d);
}

void onerust_ui_push_event(
    void *handle,
    const char *mountpoint,
    const char *badge,
    const char *title,
    const char *subtitle
) {
    SnapshotUpdate *u = (SnapshotUpdate *)handle;
    EventRowData *e = g_new0(EventRowData, 1);
    e->mountpoint = dup_cstr(mountpoint);
    e->badge = dup_cstr(badge);
    e->title = dup_cstr(title);
    e->subtitle = dup_cstr(subtitle);
    g_ptr_array_add(u->events, e);
}

void onerust_ui_push_radar(
    void *handle,
    const char *full_path,
    const char *name,
    const char *relative_path,
    const char *size_label,
    const char *state,
    int pinned
) {
    SnapshotUpdate *u = (SnapshotUpdate *)handle;
    RadarRowData *r = g_new0(RadarRowData, 1);
    r->full_path = dup_cstr(full_path);
    r->name = dup_cstr(name);
    r->relative_path = dup_cstr(relative_path);
    r->size_label = dup_cstr(size_label);
    r->state = dup_cstr(state);
    r->pinned = pinned ? TRUE : FALSE;
    g_ptr_array_add(u->radar, r);
}

void onerust_ui_commit_update(void *handle) {
    g_idle_add(apply_snapshot_idle, handle);
}

void onerust_ui_show_alert(const char *title, const char *body, int is_error) {
    AlertMsg *m = g_new0(AlertMsg, 1);
    m->title = dup_cstr(title);
    m->body = dup_cstr(body);
    m->is_error = is_error ? TRUE : FALSE;
    g_idle_add(show_alert_idle, m);
}

void onerust_ui_show_window(void) {
    g_idle_add(show_window_idle, NULL);
}

void onerust_ui_quit(void) {
    g_idle_add(quit_app_idle, NULL);
}
