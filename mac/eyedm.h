// The functions of crates/dm-mac, which explains them.
#include <stdbool.h>
char *_Nullable tp_start(const char *_Nullable data_dir, void (*_Nonnull wake)(void));
char *_Nullable tp_drain(void);
char *_Nullable tp_progress(void);
bool tp_do(const char *_Nonnull command);
void tp_shutdown(void);
void tp_free(char *_Nullable p);
