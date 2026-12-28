// What Swift of the iPhone app needs from Objective-C: one call.
#ifndef GRINSIGHT_NETWORK_PATH_H
#define GRINSIGHT_NETWORK_PATH_H

// From now on the wallet is told when the phone has a network again. Nothing
// is sent and no address is read: the system only says that there is a path.
void gs_watch_network(void);

#endif
