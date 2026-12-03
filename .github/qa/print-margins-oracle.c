/* libcups 2 exposes the IPP collection through its C API; the distro Python
 * binding returns "(unknown IPP value tag 0x34)" for these same records. */
#include <cups/cups.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int number(ipp_t *row,const char *name,int *out) {
    ipp_attribute_t *a=ippFindAttribute(row,name,IPP_TAG_INTEGER);
    if (!a || ippGetCount(a)!=1) return 0;
    *out=ippGetInteger(a,0);
    return 1;
}
static const char *keyword(ipp_t *row,const char *name) {
    ipp_attribute_t *a=ippFindAttribute(row,name,IPP_TAG_KEYWORD);
    if (!a) a=ippFindAttribute(row,name,IPP_TAG_NAME);
    return a ? ippGetString(a,0,NULL) : NULL;
}
int main(int argc,char **argv) {
    if (argc!=2) return 1;
    char uri[512],res[256];
    if (snprintf(res,sizeof res,"/printers/%s",argv[1]) >= (int)sizeof res ||
        snprintf(uri,sizeof uri,"ipp://localhost%s",res) >= (int)sizeof uri) return 2;
    ipp_t *req=ippNewRequest(IPP_OP_GET_PRINTER_ATTRIBUTES);
    ippAddString(req,IPP_TAG_OPERATION,IPP_TAG_URI,"printer-uri",NULL,uri);
    ippAddString(req,IPP_TAG_OPERATION,IPP_TAG_KEYWORD,"requested-attributes",NULL,"media-col-database");
    ipp_t *reply=cupsDoRequest(CUPS_HTTP_DEFAULT,req,res);
    if (!reply || ippGetStatusCode(reply)>IPP_STATUS_OK_EVENTS_COMPLETE) return 3;
    ipp_attribute_t *db=ippFindAttribute(reply,"media-col-database",IPP_TAG_BEGIN_COLLECTION);
    if (!db) return 4;
    for (int i=0;i<ippGetCount(db);i++) {
        ipp_t *row=ippGetCollection(db,i);
        for (ipp_attribute_t *a=ippFirstAttribute(row);a;a=ippNextAttribute(row)) {
            char rendered[2048];
            ippAttributeString(a,rendered,sizeof rendered);
            fprintf(stderr,"row %d: %s (%s) %s\n", i, ippGetName(a), ippTagString(ippGetValueTag(a)), rendered);
        }
        const char *key=keyword(row,"media-key");
        if (!key) key=keyword(row,"media-size-name");
        ipp_attribute_t *size=ippFindAttribute(row,"media-size",IPP_TAG_BEGIN_COLLECTION);
        if (!key) key="-";
        if (!size || strpbrk(key,"\r\n\t")) continue;
        ipp_t *dim=ippGetCollection(size,0);
        int w,h,l,b,r,t;
        if (number(dim,"x-dimension",&w) && number(dim,"y-dimension",&h) &&
            number(row,"media-left-margin",&l) && number(row,"media-bottom-margin",&b) &&
            number(row,"media-right-margin",&r) && number(row,"media-top-margin",&t))
            printf("%s\t%d\t%d\t%d\t%d\t%d\t%d\n",key,w,h,l,b,r,t);
    }
    ippDelete(reply);
    return 0;
}
