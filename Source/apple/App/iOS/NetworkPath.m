// The window has no network of its own (ADR-073), and the Swift sources may
// not even name the framework. This file asks the system one thing: is there a
// path. The answer is a hint to look for peers again, never a leave to go
// around the route the owner chose.
#import <Network/Network.h>

#include "NetworkPath.h"
#include "grinsight_ios.h"

// kept for as long as the program runs
static nw_path_monitor_t monitor;

void gs_watch_network(void) {
    if (monitor) return;
    monitor = nw_path_monitor_create();
    if (!monitor) return;
    nw_path_monitor_set_queue(monitor, dispatch_get_main_queue());
    nw_path_monitor_set_update_handler(monitor, ^(nw_path_t path) {
        if (nw_path_get_status(path) == nw_path_status_satisfied) gs_network_ready();
    });
    nw_path_monitor_start(monitor);
}
