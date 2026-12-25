// Speech in the packaged app: does its WebKit play an MP3, complete and while it arrives?
// build-appimage.sh starts this in place of the app, so with the package's own libraries.
#include <webkit2/webkit2.h>

static const char *page =
    "<script>(async()=>{"
    // One and a half seconds of silence in the format of the speech service: 48 kbit/s, 24 kHz, mono.
    "const mp3=new Uint8Array(144*64);for(let i=0;i<mp3.length;i+=144)mp3.set([0xff,0xf3,0x64,0xc4],i);"
    "const ended=a=>new Promise((yes,no)=>{a.onended=yes;a.onerror=()=>no(new Error('playback'));a.play().catch(no);});"
    "try{"
    "await ended(new Audio(URL.createObjectURL(new Blob([mp3],{type:'audio/mpeg'}))));"
    "if(!MediaSource.isTypeSupported('audio/mpeg'))throw new Error('no streaming');"
    "const media=new MediaSource(),audio=new Audio(URL.createObjectURL(media)),end=ended(audio);"
    "await new Promise(r=>media.onsourceopen=r);const buffer=media.addSourceBuffer('audio/mpeg');"
    "for(let i=0;i<mp3.length;i+=1440){buffer.appendBuffer(mp3.subarray(i,i+1440));await new Promise(r=>buffer.onupdateend=r);}"
    "media.endOfStream();await end;document.title='passed';"
    "}catch(e){document.title='failed: '+e;}})();</script>";

static int result = 1;

static void titled(WebKitWebView *view, GParamSpec *spec, gpointer data) {
    const char *title = webkit_web_view_get_title(view);
    if (!title || !*title) return;
    g_print("Speech in the package %s\n", title);
    result = !g_str_equal(title, "passed");
    gtk_main_quit();
}

static gboolean timeout(gpointer data) {
    g_print("Speech in the package failed: no answer\n");
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    WebKitWebsitePolicies *policies =
        webkit_website_policies_new_with_policies("autoplay", WEBKIT_AUTOPLAY_ALLOW, NULL);
    GtkWidget *view = g_object_new(WEBKIT_TYPE_WEB_VIEW, "website-policies", policies, NULL);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_container_add(GTK_CONTAINER(window), view);
    g_signal_connect(view, "notify::title", G_CALLBACK(titled), NULL);
    webkit_web_view_load_html(WEBKIT_WEB_VIEW(view), page, "http://localhost/");
    gtk_widget_show_all(window);
    g_timeout_add_seconds(60, timeout, NULL);
    gtk_main();
    return result;
}
